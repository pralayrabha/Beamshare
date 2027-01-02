//! Temporary, authenticated, read-only WebDAV + HTTP browser-fallback server
//! for PC Direct Transfer (Android -> Windows File Explorer without any Windows install).
//!
//! Supported sharing scopes (all strictly read-only):
//! - Selected Files (`files`): flat list of user-selected SAF `content://` URIs.
//! - Selected Folder (`folder`): recursive folder tree via direct filesystem path or SAF `OpenDocumentTree`.
//! - Entire Storage (`storage`): recursive `/storage/emulated/0` access (requires `MANAGE_EXTERNAL_STORAGE`),
//!   protected by canonicalized path traversal and symlink-escape blocking (`path_guard`).
//!
//! Features:
//! - HTTP Digest Auth (RFC 2617, MD5, qop="auth") primary challenge so Windows 10/11 WebClient
//!   works over local HTTP without disabling BasicAuth restrictions, plus constant-time Basic fallback.
//! - Zero-copy bounded-buffer streaming (`Bytes::from_owner` recycling 1–4 MiB buffers) with
//!   backpressure and cancellation, reading directly from detached Android SAF file descriptors or `std::fs::File`.
//! - Private-network IP filter, session TTL auto-expiry, and instant credential revocation on stop.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, HeaderValue, Request, Response, StatusCode};
use axum::Router;
use bytes::Bytes;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::path_guard::{resolve_existing_path, to_relative_posix};

pub const MIN_BUFFER_BYTES: usize = 1024 * 1024; // 1 MiB
pub const MAX_BUFFER_BYTES: usize = 16 * 1024 * 1024; // 16 MiB
pub const DEFAULT_BUFFER_BYTES: usize = 4 * 1024 * 1024; // 4 MiB (matches 3f3db27 low-stall pipeline)
pub const DEFAULT_SESSION_TTL_SECS: u64 = 30 * 60; // 30 minutes
const POOL_SLOTS_PER_STREAM: usize = 4; // 4–16 MiB bounded native RAM per active stream (at 4 MiB default = 16 MiB)
const SAF_DIR_CACHE_TTL: Duration = Duration::from_secs(3);
const SAF_DIR_CACHE_MAX: usize = 64;
const REALM: &str = "X-Share PC Direct";

/// RFC 3986 path-segment encode set (keeps unreserved chars literal for clean WebDAV hrefs).
const PATH_SEG_ENCODE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}')
    .add(b'&')
    .add(b'+')
    .add(b'=')
    .add(b':')
    .add(b'@')
    .add(b';')
    .add(b',');

pub type FdOpener = Arc<dyn Fn(&str) -> Result<std::fs::File, String> + Send + Sync>;
pub type TreeLister = Arc<dyn Fn(&str, &str) -> Result<Vec<DavEntry>, String> + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedDirectFile {
    pub id: String,
    pub name: String,
    pub uri: String,
    pub size: u64,
    pub mime_type: String,
    #[serde(default)]
    pub modified_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DavEntry {
    pub name: String,
    #[serde(default)]
    pub rel_path: String,
    pub is_dir: bool,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub modified_unix: u64,
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectTransferConfig {
    pub bind_ip: String,
    #[serde(default)]
    pub port: u16,
    /// Optional preferred FTP port (e.g. `2121`) for native Windows File Explorer support.
    #[serde(default)]
    pub ftp_port: Option<u16>,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// When `Some(false)` (or when both username and password are empty), skips HTTP authentication.
    #[serde(default)]
    pub require_auth: Option<bool>,
    #[serde(default = "default_buffer_bytes")]
    pub buffer_size_bytes: usize,
    #[serde(default = "default_session_ttl")]
    pub session_ttl_secs: u64,
    /// `"files"` | `"folder"` | `"storage"` (empty inferred from `root_path` / `tree_uri` / `files`).
    #[serde(default)]
    pub share_kind: String,
    /// Canonicalizable local filesystem directory root (used by `storage` or filesystem-backed `folder`).
    #[serde(default)]
    pub root_path: Option<String>,
    /// Android SAF `OpenDocumentTree` URI (used by `folder` when filesystem access is unavailable).
    #[serde(default)]
    pub tree_uri: Option<String>,
    /// Human-readable label shown in Explorer/browser header (e.g. `"DCIM"` or `"Internal Storage"`).
    #[serde(default)]
    pub root_label: String,
    #[serde(default)]
    pub files: Vec<SharedDirectFile>,
}

fn default_buffer_bytes() -> usize {
    DEFAULT_BUFFER_BYTES
}

fn default_session_ttl() -> u64 {
    DEFAULT_SESSION_TTL_SECS
}

fn resolve_share_kind(config: &DirectTransferConfig) -> String {
    match config.share_kind.trim().to_ascii_lowercase().as_str() {
        "storage" => "storage".into(),
        "folder" => "folder".into(),
        "files" => "files".into(),
        _ => {
            if config.root_path.as_deref().is_some_and(|s| !s.trim().is_empty())
                || config.tree_uri.as_deref().is_some_and(|s| !s.trim().is_empty())
            {
                "folder".into()
            } else {
                "files".into()
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DirectTransferStatus {
    pub running: bool,
    pub share_kind: String,
    pub root_label: String,
    pub bind_ip: String,
    pub port: u16,
    pub ftp_port: u16,
    pub username: String,
    pub active_client_ip: String,
    pub active_file: String,
    pub active_streams: u32,
    pub current_file_bytes: u64,
    pub current_file_size: u64,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub avg_speed_bps: f64,
    pub elapsed_secs: u64,
    pub completed_files: u32,
    pub total_files: usize,
    pub expired: bool,
    pub cancelled: bool,
    pub completed: bool,
    pub remaining_ttl_secs: u64,
    pub ftp_connected: bool,
    pub ftp_remaining_secs: u64,
    pub buffer_size_mb: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

const MAX_DIRECT_HISTORY: usize = 200;
const FTP_CONNECTED_TTL_SECS: u64 = 30 * 60;

struct Metrics {
    active_client_ip: String,
    active_file: String,
    active_streams: u32,
    current_file_bytes: u64,
    current_file_size: u64,
    bytes_transferred: u64,
    transfer_started_at: Option<Instant>,
    last_sample_at: Option<Instant>,
    last_sample_bytes: u64,
    speed_bps: f64,
    completed_ids: HashSet<String>,
    history: Vec<shared::ServerHistoryEvent>,
    ftp_expires_at: Option<Instant>,
    expired: bool,
    cancelled: bool,
    last_error: Option<String>,
}

enum ShareSource {
    Files {
        by_name: Arc<HashMap<String, DavEntry>>,
        ordered: Arc<Vec<DavEntry>>,
    },
    LocalFs {
        canonical_root: PathBuf,
    },
    SafTree {
        tree_uri: String,
        lister: TreeLister,
        cache: Arc<Mutex<HashMap<String, (Instant, Vec<DavEntry>)>>>,
    },
}

#[derive(Clone)]
pub struct WebDavState {
    pub share_kind: String,
    pub root_label: String,
    pub bind_ip: String,
    pub port: u16,
    pub ftp_port: u16,
    pub username: String,
    password: String,
    pub require_auth: bool,
    nonce: String,
    pub buffer_size_bytes: usize,
    pub expires_at: Instant,
    pub total_bytes: u64,
    pub total_files: usize,
    source: Arc<ShareSource>,
    opener: FdOpener,
    metrics: Arc<Mutex<Metrics>>,
    pub(crate) shutdown: CancellationToken,
}

impl WebDavState {
    pub fn new(
        config: DirectTransferConfig,
        bound_port: u16,
        bound_ftp_port: u16,
        opener: FdOpener,
        lister: Option<TreeLister>,
        shutdown: CancellationToken,
    ) -> Result<Self, String> {
        let buf_bytes = config
            .buffer_size_bytes
            .clamp(MIN_BUFFER_BYTES, MAX_BUFFER_BYTES);
        let ttl = config.session_ttl_secs.clamp(30, 6 * 3600);
        let share_kind = resolve_share_kind(&config);
        let root_label = if config.root_label.trim().is_empty() {
            match share_kind.as_str() {
                "storage" => "Internal Storage".into(),
                "folder" => "Shared Folder".into(),
                _ => "X-Share Share".into(),
            }
        } else {
            config.root_label.trim().to_string()
        };

        let (source, total_bytes, total_files) = if let Some(root_raw) =
            config.root_path.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let canonical_root = std::fs::canonicalize(root_raw)
                .map_err(|e| format!("Cannot open shared folder '{root_raw}': {e}"))?;
            if !canonical_root.is_dir() {
                return Err(format!("Shared path '{root_raw}' is not a directory."));
            }
            (ShareSource::LocalFs { canonical_root }, 0u64, 0usize)
        } else if let Some(tree_uri) =
            config.tree_uri.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            let Some(tree_lister) = lister else {
                return Err("Folder tree browsing callback is not available on this platform.".into());
            };
            (
                ShareSource::SafTree {
                    tree_uri: tree_uri.to_string(),
                    lister: tree_lister,
                    cache: Arc::new(Mutex::new(HashMap::new())),
                },
                0u64,
                0usize,
            )
        } else {
            let mut used_names = HashSet::<String>::new();
            let mut ordered = Vec::with_capacity(config.files.len());
            let mut by_name = HashMap::with_capacity(config.files.len());
            let mut total = 0u64;

            for f in config.files {
                let safe = unique_virtual_name(&sanitize_virtual_name(&f.name), &mut used_names);
                let mime = if f.mime_type.trim().is_empty() {
                    guess_mime(&safe).to_string()
                } else {
                    f.mime_type
                };
                let modified_unix = if f.modified_unix == 0 {
                    now_unix()
                } else {
                    f.modified_unix
                };
                total = total.saturating_add(f.size);
                let entry = DavEntry {
                    name: safe.clone(),
                    rel_path: safe.clone(),
                    is_dir: false,
                    size: f.size,
                    mime_type: mime,
                    modified_unix,
                    uri: f.uri,
                    id: f.id,
                };
                by_name.insert(safe, entry.clone());
                ordered.push(entry);
            }
            let count = ordered.len();
            (
                ShareSource::Files {
                    by_name: Arc::new(by_name),
                    ordered: Arc::new(ordered),
                },
                total,
                count,
            )
        };

        let nonce = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());

        let require_auth = config
            .require_auth
            .unwrap_or(!config.username.trim().is_empty() || !config.password.trim().is_empty());

        Ok(Self {
            share_kind,
            root_label,
            bind_ip: config.bind_ip,
            port: bound_port,
            ftp_port: bound_ftp_port,
            username: config.username,
            password: config.password,
            require_auth,
            nonce,
            buffer_size_bytes: buf_bytes,
            expires_at: Instant::now() + Duration::from_secs(ttl),
            total_bytes,
            total_files,
            source: Arc::new(source),
            opener,
            metrics: Arc::new(Mutex::new(Metrics {
                active_client_ip: String::new(),
                active_file: String::new(),
                active_streams: 0,
                current_file_bytes: 0,
                current_file_size: 0,
                bytes_transferred: 0,
                transfer_started_at: None,
                last_sample_at: None,
                last_sample_bytes: 0,
                speed_bps: 0.0,
                completed_ids: HashSet::new(),
                history: Vec::new(),
                ftp_expires_at: None,
                expired: false,
                cancelled: false,
                last_error: None,
            })),
            shutdown,
        })
    }

    pub fn snapshot(&self, running: bool) -> DirectTransferStatus {
        let m = self.metrics.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let elapsed_secs = m
            .transfer_started_at
            .map(|s| s.elapsed().as_secs())
            .unwrap_or(0);
        let avg_speed_bps = m
            .transfer_started_at
            .map(|s| {
                let dt = s.elapsed().as_secs_f64();
                if dt > 0.05 {
                    m.bytes_transferred as f64 / dt
                } else {
                    m.speed_bps
                }
            })
            .unwrap_or(0.0);
        let (ftp_connected, ftp_remaining_secs) = match m.ftp_expires_at {
            Some(exp) => (true, exp.saturating_duration_since(now).as_secs()),
            None => (false, 0),
        };
        let remaining_ttl_secs = if ftp_connected {
            ftp_remaining_secs
        } else {
            self.expires_at.saturating_duration_since(now).as_secs()
        };
        let completed_files = m.completed_ids.len() as u32;
        // Folder & Storage modes stay mounted/browsable until stopped or expired.
        let completed = self.share_kind == "files"
            && self.total_files > 0
            && completed_files as usize >= self.total_files
            && m.active_streams == 0;

        DirectTransferStatus {
            running: running && !self.shutdown.is_cancelled() && !m.expired,
            share_kind: self.share_kind.clone(),
            root_label: self.root_label.clone(),
            bind_ip: self.bind_ip.clone(),
            port: self.port,
            ftp_port: self.ftp_port,
            username: self.username.clone(),
            active_client_ip: m.active_client_ip.clone(),
            active_file: m.active_file.clone(),
            active_streams: m.active_streams,
            current_file_bytes: m.current_file_bytes,
            current_file_size: m.current_file_size,
            bytes_transferred: m.bytes_transferred,
            total_bytes: self.total_bytes,
            speed_bps: if m.active_streams > 0 { m.speed_bps } else { 0.0 },
            avg_speed_bps,
            elapsed_secs,
            completed_files,
            total_files: self.total_files,
            expired: m.expired,
            cancelled: m.cancelled,
            completed,
            remaining_ttl_secs,
            ftp_connected,
            ftp_remaining_secs,
            buffer_size_mb: (self.buffer_size_bytes / (1024 * 1024)).max(1) as u32,
            last_error: m.last_error.clone(),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn record_client_connected(&self, ip: &str) {
        if let Ok(mut m) = self.metrics.lock() {
            m.active_client_ip = ip.to_string();
        }
    }

    /// Starts the exact 30-minute FTP countdown the first time a client connects through FTP.
    pub(crate) fn record_ftp_client_connected(&self, ip: &str) {
        if let Ok(mut m) = self.metrics.lock() {
            m.active_client_ip = ip.to_string();
            if m.ftp_expires_at.is_none() {
                m.ftp_expires_at = Some(Instant::now() + Duration::from_secs(FTP_CONNECTED_TTL_SECS));
            }
        }
    }

    pub(crate) fn record_stream_start(&self, file_name: &str, start: u64, total_size: u64) {
        if let Ok(mut m) = self.metrics.lock() {
            m.active_streams = m.active_streams.saturating_add(1);
            m.active_file = file_name.to_string();
            m.current_file_bytes = start;
            m.current_file_size = total_size;
            if m.transfer_started_at.is_none() {
                let now = Instant::now();
                m.transfer_started_at = Some(now);
                m.last_sample_at = Some(now);
                m.last_sample_bytes = m.bytes_transferred;
            }
        }
    }

    pub(crate) fn record_stream_progress(&self, delta_bytes: u64, file_pos: u64) {
        if let Ok(mut m) = self.metrics.lock() {
            m.bytes_transferred = m.bytes_transferred.saturating_add(delta_bytes);
            m.current_file_bytes = file_pos.min(m.current_file_size.max(file_pos));
            let now = Instant::now();
            if let Some(last) = m.last_sample_at {
                let dt = now.duration_since(last).as_secs_f64();
                if dt >= 0.15 {
                    let delta = m.bytes_transferred.saturating_sub(m.last_sample_bytes);
                    let instant = delta as f64 / dt;
                    m.speed_bps = if m.speed_bps <= 0.0 {
                        instant
                    } else {
                        m.speed_bps * 0.55 + instant * 0.45
                    };
                    m.last_sample_at = Some(now);
                    m.last_sample_bytes = m.bytes_transferred;
                }
            }
        }
    }

    pub(crate) fn record_stream_end(&self) {
        if let Ok(mut m) = self.metrics.lock() {
            m.active_streams = m.active_streams.saturating_sub(1);
            if m.active_streams == 0 {
                m.speed_bps = 0.0;
            }
        }
    }

    pub(crate) fn mark_file_completed(&self, file_id: &str) {
        if let Ok(mut m) = self.metrics.lock() {
            m.completed_ids.insert(file_id.to_string());
        }
    }

    pub(crate) fn record_error(&self, msg: &str) {
        if let Ok(mut m) = self.metrics.lock() {
            m.last_error = Some(msg.to_string());
        }
    }

    pub fn record_history(&self, action: &str, file_name: &str, peer_name: &str, size: u64, detail: &str) {
        if file_name.trim().is_empty() {
            return;
        }
        if let Ok(mut m) = self.metrics.lock() {
            m.history.push(shared::ServerHistoryEvent {
                action: action.to_string(),
                file_name: file_name.to_string(),
                peer_name: peer_name.to_string(),
                size,
                detail: detail.to_string(),
                ts_secs: now_unix(),
            });
            if m.history.len() > MAX_DIRECT_HISTORY {
                let extra = m.history.len() - MAX_DIRECT_HISTORY;
                m.history.drain(0..extra);
            }
        }
    }

    pub fn drain_history(&self) -> Vec<shared::ServerHistoryEvent> {
        self.metrics
            .lock()
            .map(|mut m| std::mem::take(&mut m.history))
            .unwrap_or_default()
    }

    pub fn mark_cancelled(&self) {
        if let Ok(mut m) = self.metrics.lock() {
            m.cancelled = true;
        }
        self.shutdown.cancel();
    }

    fn mark_expired(&self) {
        if let Ok(mut m) = self.metrics.lock() {
            m.expired = true;
        }
        self.shutdown.cancel();
    }
}

pub struct RunningDirectServer {
    pub state: WebDavState,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl RunningDirectServer {
    pub fn stop(mut self) {
        self.state.mark_cancelled();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Starts the temporary read-only WebDAV + HTML fallback server bound strictly to `config.bind_ip`.
pub fn start_direct_server(
    config: DirectTransferConfig,
    opener: FdOpener,
) -> Result<RunningDirectServer, String> {
    start_direct_server_with_lister(config, opener, None)
}

/// Starts the temporary read-only WebDAV + HTML fallback server with an optional SAF DocumentTree lister.
pub fn start_direct_server_with_lister(
    config: DirectTransferConfig,
    opener: FdOpener,
    lister: Option<TreeLister>,
) -> Result<RunningDirectServer, String> {
    let require_auth = config
        .require_auth
        .unwrap_or(!config.username.trim().is_empty() || !config.password.trim().is_empty());
    if require_auth && (config.username.trim().is_empty() || config.password.trim().len() < 6) {
        return Err("Session username and a strong password (6+ chars) are required.".into());
    }
    let has_root = config
        .root_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let has_tree = config
        .tree_uri
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if !has_root && !has_tree && config.files.is_empty() {
        return Err("Select files, a folder, or storage before starting PC Direct Transfer.".into());
    }

    let ip: IpAddr = config
        .bind_ip
        .trim()
        .parse()
        .map_err(|_| format!("Invalid local IP address '{}'.", config.bind_ip))?;
    if !is_allowed_local_ip(ip) {
        return Err(format!(
            "Refusing to bind to non-local IP '{}'. Connect to Wi-Fi or Android Hotspot first.",
            config.bind_ip
        ));
    }

    let requested_port = config.port;
    let requested_ftp_port = config.ftp_port.unwrap_or(0);
    let bind_addr = SocketAddr::new(ip, requested_port);
    let shutdown = CancellationToken::new();
    let shutdown_srv = shutdown.clone();
    let shutdown_ttl = shutdown.clone();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .build()
        .map_err(|e| format!("Tokio runtime error: {e}"))?;

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(u16, WebDavState), String>>();
    let cfg_clone = config.clone();

    let thread = std::thread::Builder::new()
        .name("pc-direct-webdav".into())
        .spawn(move || {
            rt.block_on(async move {
                let listener = match TcpListener::bind(bind_addr).await {
                    Ok(l) => l,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("Failed to bind {bind_addr}: {e}")));
                        return;
                    }
                };
                let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(requested_port);

                let ftp_listener = match TcpListener::bind(SocketAddr::new(ip, requested_ftp_port)).await {
                    Ok(l) => Some(l),
                    Err(e) => {
                        warn!("FTP preferred port {requested_ftp_port} busy ({e}), falling back to ephemeral port.");
                        TcpListener::bind(SocketAddr::new(ip, 0)).await.ok()
                    }
                };
                let bound_ftp_port = ftp_listener
                    .as_ref()
                    .and_then(|l| l.local_addr().ok())
                    .map(|a| a.port())
                    .unwrap_or(0);

                let state = match WebDavState::new(
                    cfg_clone,
                    bound_port,
                    bound_ftp_port,
                    opener,
                    lister,
                    shutdown_srv.clone(),
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let ttl_state = state.clone();

                tokio::spawn(async move {
                    let mut interval = tokio::time::interval(Duration::from_secs(1));
                    loop {
                        tokio::select! {
                            _ = interval.tick() => {
                                let now = Instant::now();
                                let hard_expired = now >= ttl_state.expires_at;
                                let ftp_expired = ttl_state
                                    .metrics
                                    .lock()
                                    .ok()
                                    .and_then(|m| m.ftp_expires_at)
                                    .map(|exp| now >= exp)
                                    .unwrap_or(false);
                                if hard_expired || ftp_expired {
                                    info!(
                                        "PC Direct Transfer stopped automatically (ftp_expired={ftp_expired}, hard_expired={hard_expired})."
                                    );
                                    ttl_state.mark_expired();
                                    break;
                                }
                            }
                            _ = shutdown_ttl.cancelled() => break,
                        }
                    }
                });

                if let Some(fl) = ftp_listener {
                    crate::ftp::spawn_ftp_server(fl, state.clone());
                }

                let router = build_webdav_router(state.clone());
                info!(
                    "PC Direct Transfer ready: ftp://{ip}:{bound_ftp_port}/ and http://{ip}:{bound_port}/"
                );
                let _ = ready_tx.send(Ok((bound_port, state)));

                let res = axum::serve(
                    DirectTunedListener(listener),
                    router.into_make_service_with_connect_info::<PeerAddr>(),
                )
                .with_graceful_shutdown(async move {
                    shutdown_srv.cancelled().await;
                })
                .await;
                if let Err(e) = res {
                    error!("PC Direct Transfer server stopped with error: {e}");
                }
            });
        })
        .map_err(|e| format!("Failed to spawn WebDAV thread: {e}"))?;

    let (_, state) = match ready_rx.recv() {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            let _ = thread.join();
            return Err(e);
        }
        Err(_) => {
            let _ = thread.join();
            return Err("PC Direct Transfer thread exited before binding.".into());
        }
    };

    Ok(RunningDirectServer {
        state,
        thread: Some(thread),
    })
}

#[derive(Clone, Copy, Debug)]
struct PeerAddr(SocketAddr);

struct DirectTunedListener(TcpListener);

impl axum::serve::Listener for DirectTunedListener {
    type Io = tokio::net::TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.0.accept().await {
                Ok((stream, addr)) => {
                    let _ = stream.set_nodelay(true);
                    let sock = socket2::SockRef::from(&stream);
                    let _ = sock.set_send_buffer_size(8 * 1024 * 1024);
                    let _ = sock.set_recv_buffer_size(8 * 1024 * 1024);
                    return (stream, addr);
                }
                Err(e) => {
                    warn!("WebDAV accept error: {e}");
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, DirectTunedListener>>
    for PeerAddr
{
    fn connect_info(target: axum::serve::IncomingStream<'_, DirectTunedListener>) -> Self {
        Self(*target.remote_addr())
    }
}

pub fn build_webdav_router(state: WebDavState) -> Router {
    Router::new()
        .fallback(handle_webdav)
        .with_state(state)
}

async fn handle_webdav(
    axum::extract::State(state): axum::extract::State<WebDavState>,
    req: Request<Body>,
) -> Response<Body> {
    if state.shutdown.is_cancelled() {
        return text_response(StatusCode::GONE, "Session ended.");
    }

    // Strict local-network client IP check (defense in depth against public exposure).
    let client_ip = req
        .extensions()
        .get::<ConnectInfo<PeerAddr>>()
        .map(|c| c.0 .0.ip());
    if let Some(ip) = client_ip {
        if !is_allowed_local_ip(ip) {
            return text_response(StatusCode::FORBIDDEN, "Local network access only.");
        }
    }

    let method = req.method().as_str().to_ascii_uppercase();
    let raw_path = req.uri().path().to_string();
    let raw_query = req.uri().query().unwrap_or("").to_string();
    let headers = req.headers().clone();

    // Windows Explorer sends OPTIONS before authenticating to probe WebDAV capability headers.
    if method == "OPTIONS" {
        return options_response();
    }

    // Reject all mutating WebDAV/HTTP methods (strictly read-only share!).
    if matches!(
        method.as_str(),
        "PUT" | "POST" | "DELETE" | "MKCOL" | "MOVE" | "COPY" | "PROPPATCH" | "LOCK" | "UNLOCK" | "PATCH"
    ) {
        return Response::builder()
            .status(StatusCode::FORBIDDEN)
            .header(header::ALLOW, "OPTIONS, GET, HEAD, PROPFIND")
            .body(Body::from("Read-only share: write operations are disabled."))
            .unwrap();
    }

    // Authenticate PROPFIND / GET / HEAD when session credentials are enabled.
    if state.require_auth
        && !verify_auth(
            &headers,
            &method,
            req.uri().path_and_query().map(|pq| pq.as_str()).unwrap_or("/"),
            &state,
        )
    {
        return unauthorized_response(&state.nonce);
    }

    // Record connected Windows/client IP after authentication.
    if let Some(ip) = client_ip {
        if let Ok(mut m) = state.metrics.lock() {
            m.active_client_ip = ip.to_string();
        }
    }

    // Normalize virtual path (only root `/` or a single selected file `/<name>`).
    let rel = normalize_dav_path(&raw_path);
    let Some(rel_path) = rel else {
        return text_response(StatusCode::FORBIDDEN, "Invalid path.");
    };

    match method.as_str() {
        "PROPFIND" => handle_propfind(&state, &rel_path, &headers).await,
        "HEAD" => handle_head(&state, &rel_path).await,
        "GET" => {
            let is_download = raw_query.contains("dl=1");
            handle_get(&state, &rel_path, &headers, is_download).await
        }
        _ => Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "OPTIONS, GET, HEAD, PROPFIND")
            .body(Body::from("Method not allowed"))
            .unwrap(),
    }
}

pub(crate) async fn resolve_entry(state: &WebDavState, rel_path: &str) -> Result<Option<DavEntry>, String> {
    if rel_path.is_empty() {
        return Ok(Some(DavEntry {
            name: state.root_label.clone(),
            rel_path: String::new(),
            is_dir: true,
            size: 0,
            mime_type: String::new(),
            modified_unix: now_unix(),
            uri: String::new(),
            id: "root".into(),
        }));
    }

    match state.source.as_ref() {
        ShareSource::Files { by_name, .. } => {
            if rel_path.contains('/') {
                return Ok(None);
            }
            Ok(by_name.get(rel_path).cloned())
        }
        ShareSource::LocalFs { canonical_root } => {
            let root = canonical_root.clone();
            let rel = rel_path.to_string();
            tokio::task::spawn_blocking(move || {
                let target = match resolve_existing_path(&root, &rel) {
                    Ok(p) => p,
                    Err(shared::FileExplorerError::NotFound(_)) => return Ok(None),
                    Err(shared::FileExplorerError::InvalidPath(msg)) => return Err(format!("FORBIDDEN:{msg}")),
                    Err(e) => return Err(e.to_string()),
                };
                let meta = match std::fs::metadata(&target) {
                    Ok(m) => m,
                    Err(_) => return Ok(None),
                };
                let clean_rel = to_relative_posix(&root, &target);
                let name = target
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let is_dir = meta.is_dir();
                let size = if is_dir { 0 } else { meta.len() };
                let modified_unix = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or_else(now_unix);
                let id = md5_hex(clean_rel.as_bytes());
                Ok(Some(DavEntry {
                    name: name.clone(),
                    rel_path: clean_rel,
                    is_dir,
                    size,
                    mime_type: if is_dir { String::new() } else { guess_mime(&name).to_string() },
                    modified_unix,
                    uri: target.display().to_string(),
                    id,
                }))
            })
            .await
            .map_err(|e| format!("Directory lookup error: {e}"))?
        }
        ShareSource::SafTree { .. } => {
            let (parent, leaf) = match rel_path.rsplit_once('/') {
                Some((p, l)) => (p, l),
                None => ("", rel_path),
            };
            let children = list_dir(state, parent).await?;
            Ok(children.into_iter().find(|c| c.name == leaf))
        }
    }
}

pub(crate) async fn list_dir(state: &WebDavState, rel_path: &str) -> Result<Vec<DavEntry>, String> {
    match state.source.as_ref() {
        ShareSource::Files { ordered, .. } => {
            if rel_path.is_empty() {
                Ok(ordered.as_ref().clone())
            } else {
                Ok(Vec::new())
            }
        }
        ShareSource::LocalFs { canonical_root } => {
            let root = canonical_root.clone();
            let rel = rel_path.to_string();
            tokio::task::spawn_blocking(move || {
                let dir_path = match resolve_existing_path(&root, &rel) {
                    Ok(p) => p,
                    Err(shared::FileExplorerError::InvalidPath(msg)) => return Err(format!("FORBIDDEN:{msg}")),
                    Err(e) => return Err(e.to_string()),
                };
                if !dir_path.is_dir() {
                    return Err("Path is not a directory.".into());
                }
                let rd = std::fs::read_dir(&dir_path)
                    .map_err(|e| format!("Cannot read directory: {e}"))?;
                let mut out = Vec::new();
                for item in rd.flatten() {
                    let path = item.path();
                    // Verify symlink containment before exposing entries.
                    let Ok(canon) = std::fs::canonicalize(&path) else {
                        continue;
                    };
                    if !canon.starts_with(&root) {
                        continue;
                    }
                    let Ok(meta) = std::fs::metadata(&canon) else {
                        continue;
                    };
                    let Some(name) = item.file_name().to_str().map(str::to_string) else {
                        continue;
                    };
                    let clean_rel = to_relative_posix(&root, &canon);
                    if clean_rel.is_empty() {
                        continue;
                    }
                    let is_dir = meta.is_dir();
                    let size = if is_dir { 0 } else { meta.len() };
                    let modified_unix = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or_else(now_unix);
                    out.push(DavEntry {
                        id: md5_hex(clean_rel.as_bytes()),
                        mime_type: if is_dir { String::new() } else { guess_mime(&name).to_string() },
                        uri: canon.display().to_string(),
                        name,
                        rel_path: clean_rel,
                        is_dir,
                        size,
                        modified_unix,
                    });
                }
                out.sort_by(|a, b| {
                    b.is_dir
                        .cmp(&a.is_dir)
                        .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
                });
                Ok(out)
            })
            .await
            .map_err(|e| format!("Directory read error: {e}"))?
        }
        ShareSource::SafTree { tree_uri, lister, cache } => {
            if let Ok(g) = cache.lock() {
                if let Some((at, entries)) = g.get(rel_path) {
                    if at.elapsed() < SAF_DIR_CACHE_TTL {
                        return Ok(entries.clone());
                    }
                }
            }
            let tu = tree_uri.clone();
            let rp = rel_path.to_string();
            let ls = lister.clone();
            let mut entries = tokio::task::spawn_blocking(move || ls(&tu, &rp))
                .await
                .map_err(|e| format!("Folder lister error: {e}"))??;
            for e in entries.iter_mut() {
                if e.rel_path.is_empty() {
                    e.rel_path = if rel_path.is_empty() {
                        e.name.clone()
                    } else {
                        format!("{rel_path}/{}", e.name)
                    };
                }
                if e.id.is_empty() {
                    e.id = md5_hex(e.rel_path.as_bytes());
                }
                if !e.is_dir && e.mime_type.trim().is_empty() {
                    e.mime_type = guess_mime(&e.name).to_string();
                }
                if e.modified_unix == 0 {
                    e.modified_unix = now_unix();
                }
            }
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            });
            if let Ok(mut g) = cache.lock() {
                if g.len() >= SAF_DIR_CACHE_MAX {
                    g.clear();
                }
                g.insert(rel_path.to_string(), (Instant::now(), entries.clone()));
            }
            Ok(entries)
        }
    }
}

pub(crate) async fn open_entry_file(state: &WebDavState, entry: &DavEntry) -> Result<std::fs::File, String> {
    match state.source.as_ref() {
        ShareSource::LocalFs { canonical_root } => {
            let root = canonical_root.clone();
            let rel = entry.rel_path.clone();
            tokio::task::spawn_blocking(move || {
                let target = resolve_existing_path(&root, &rel).map_err(|e| e.to_string())?;
                std::fs::File::open(&target).map_err(|e| format!("Cannot open file: {e}"))
            })
            .await
            .map_err(|e| format!("Open error: {e}"))?
        }
        ShareSource::Files { .. } | ShareSource::SafTree { .. } => {
            let opener = state.opener.clone();
            let uri = entry.uri.clone();
            tokio::task::spawn_blocking(move || opener(&uri))
                .await
                .map_err(|e| format!("Reader error: {e}"))?
        }
    }
}

fn options_response() -> Response<Body> {
    Response::builder()
        .status(StatusCode::OK)
        .header("DAV", "1, 2")
        .header("MS-Author-Via", "DAV")
        .header(header::ALLOW, "OPTIONS, GET, HEAD, PROPFIND")
        .header("Public", "OPTIONS, GET, HEAD, PROPFIND")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, "0")
        .body(Body::empty())
        .unwrap()
}

fn unauthorized_response(nonce: &str) -> Response<Body> {
    // Primary challenge is HTTP Digest (supported natively by Windows WebClient over plain HTTP!).
    let digest = format!(
        "Digest realm=\"{REALM}\", nonce=\"{nonce}\", qop=\"auth\", algorithm=MD5"
    );
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(header::WWW_AUTHENTICATE, digest)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from("Authentication required for X-Share PC Direct Transfer."))
        .unwrap()
}

async fn handle_propfind(state: &WebDavState, rel_path: &str, headers: &HeaderMap) -> Response<Body> {
    let depth = headers
        .get("depth")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim())
        .unwrap_or("1");

    let target = match resolve_entry(state, rel_path).await {
        Ok(Some(e)) => e,
        Ok(None) => return text_response(StatusCode::NOT_FOUND, "Not found."),
        Err(e) if e.starts_with("FORBIDDEN:") => return text_response(StatusCode::FORBIDDEN, "Invalid path."),
        Err(e) => return text_response(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };

    let mut xml = String::with_capacity(1024);
    xml.push_str(r#"<?xml version="1.0" encoding="utf-8"?>"#);
    xml.push_str(r#"<D:multistatus xmlns:D="DAV:">"#);

    if target.is_dir {
        xml.push_str(&dir_propfind_xml(&target));
        if depth != "0" {
            let children = match list_dir(state, &target.rel_path).await {
                Ok(c) => c,
                Err(e) if e.starts_with("FORBIDDEN:") => {
                    return text_response(StatusCode::FORBIDDEN, "Invalid path.");
                }
                Err(e) => return text_response(StatusCode::INTERNAL_SERVER_ERROR, &e),
            };
            for child in children {
                if child.is_dir {
                    xml.push_str(&dir_propfind_xml(&child));
                } else {
                    xml.push_str(&file_propfind_xml(&child));
                }
            }
        }
    } else {
        xml.push_str(&file_propfind_xml(&target));
    }

    xml.push_str("</D:multistatus>");
    Response::builder()
        .status(StatusCode::MULTI_STATUS)
        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
        .header("DAV", "1, 2")
        .header(header::CONTENT_LENGTH, xml.len().to_string())
        .body(Body::from(xml))
        .unwrap()
}

fn dir_propfind_xml(d: &DavEntry) -> String {
    let href = if d.rel_path.is_empty() {
        "/".to_string()
    } else {
        format!("/{}/", encode_rel_path(&d.rel_path))
    };
    let disp = xml_escape(&d.name);
    let last_mod = httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(d.modified_unix.max(1)));
    format!(
        "<D:response>\
          <D:href>{href}</D:href>\
          <D:propstat>\
            <D:prop>\
              <D:displayname>{disp}</D:displayname>\
              <D:resourcetype><D:collection/></D:resourcetype>\
              <D:getlastmodified>{last_mod}</D:getlastmodified>\
              <D:supportedlock/>\
            </D:prop>\
            <D:status>HTTP/1.1 200 OK</D:status>\
          </D:propstat>\
        </D:response>"
    )
}

fn file_propfind_xml(f: &DavEntry) -> String {
    let encoded = encode_rel_path(&f.rel_path);
    let disp = xml_escape(&f.name);
    let mime = xml_escape(if f.mime_type.is_empty() {
        "application/octet-stream"
    } else {
        &f.mime_type
    });
    let mod_time = UNIX_EPOCH + Duration::from_secs(f.modified_unix);
    let last_mod = httpdate::fmt_http_date(mod_time);
    let etag = format!("\"{}-{}\"", f.id, f.size);
    format!(
        "<D:response>\
          <D:href>/{encoded}</D:href>\
          <D:propstat>\
            <D:prop>\
              <D:displayname>{disp}</D:displayname>\
              <D:getcontentlength>{}</D:getcontentlength>\
              <D:getcontenttype>{mime}</D:getcontenttype>\
              <D:getetag>{}</D:getetag>\
              <D:getlastmodified>{last_mod}</D:getlastmodified>\
              <D:resourcetype/>\
              <D:supportedlock/>\
            </D:prop>\
            <D:status>HTTP/1.1 200 OK</D:status>\
          </D:propstat>\
        </D:response>",
        f.size,
        xml_escape(&etag)
    )
}

async fn handle_head(state: &WebDavState, rel_path: &str) -> Response<Body> {
    let entry = match resolve_entry(state, rel_path).await {
        Ok(Some(e)) => e,
        Ok(None) => return Response::builder().status(StatusCode::NOT_FOUND).body(Body::empty()).unwrap(),
        Err(e) if e.starts_with("FORBIDDEN:") => {
            return Response::builder().status(StatusCode::FORBIDDEN).body(Body::empty()).unwrap();
        }
        Err(_) => {
            return Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .body(Body::empty())
                .unwrap();
        }
    };
    if entry.is_dir {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header("DAV", "1, 2")
            .header("MS-Author-Via", "DAV")
            .body(Body::empty())
            .unwrap();
    }
    let last_mod = httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(entry.modified_unix));
    let etag = format!("\"{}-{}\"", entry.id, entry.size);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, safe_header_value(&entry.mime_type, "application/octet-stream"))
        .header(header::CONTENT_LENGTH, entry.size.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::LAST_MODIFIED, last_mod)
        .header(header::ETAG, etag)
        .body(Body::empty())
        .unwrap()
}

async fn handle_get(
    state: &WebDavState,
    rel_path: &str,
    headers: &HeaderMap,
    force_attachment: bool,
) -> Response<Body> {
    let entry = match resolve_entry(state, rel_path).await {
        Ok(Some(e)) => e,
        Ok(None) => return text_response(StatusCode::NOT_FOUND, "Not found."),
        Err(e) if e.starts_with("FORBIDDEN:") => return text_response(StatusCode::FORBIDDEN, "Invalid path."),
        Err(e) => return text_response(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    if entry.is_dir {
        handle_browser_index(state, &entry.rel_path).await
    } else {
        handle_get_file(state, entry, headers, force_attachment).await
    }
}

async fn handle_browser_index(state: &WebDavState, rel_path: &str) -> Response<Body> {
    let entries = match list_dir(state, rel_path).await {
        Ok(e) => e,
        Err(e) if e.starts_with("FORBIDDEN:") => return text_response(StatusCode::FORBIDDEN, "Invalid path."),
        Err(e) => return text_response(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };

    let mut breadcrumbs = format!("<a class=\"crumb\" href=\"/\">{}</a>", html_escape(&state.root_label));
    if !rel_path.is_empty() {
        let mut acc = Vec::new();
        for seg in rel_path.split('/') {
            acc.push(seg);
            let href = format!("/{}/", encode_rel_path(&acc.join("/")));
            breadcrumbs.push_str(&format!(
                " <span class=\"sep\">/</span> <a class=\"crumb\" href=\"{href}\">{}</a>",
                html_escape(seg)
            ));
        }
    }

    let mut rows = String::new();
    if !rel_path.is_empty() {
        let parent_href = match rel_path.rsplit_once('/') {
            Some((p, _)) => format!("/{}/", encode_rel_path(p)),
            None => "/".to_string(),
        };
        rows.push_str(&format!(
            r#"<div class="row">
  <div class="meta">
    <a class="name dirlink" href="{parent_href}">⬆ .. (Parent Folder)</a>
  </div>
</div>"#
        ));
    }

    let mut dir_count = 0usize;
    let mut file_count = 0usize;
    let mut dir_bytes = 0u64;

    for e in &entries {
        if e.is_dir {
            dir_count += 1;
            let href = format!("/{}/", encode_rel_path(&e.rel_path));
            let disp = html_escape(&e.name);
            rows.push_str(&format!(
                r#"<div class="row">
  <div class="meta">
    <a class="name dirlink" href="{href}">📁 {disp}</a>
    <div class="sub">Folder</div>
  </div>
  <a class="btn sec" href="{href}">Open</a>
</div>"#
            ));
        } else {
            file_count += 1;
            dir_bytes = dir_bytes.saturating_add(e.size);
            let href = format!("/{}?dl=1", encode_rel_path(&e.rel_path));
            let disp = html_escape(&e.name);
            let mime = html_escape(&e.mime_type);
            let size_str = format_bytes_human(e.size);
            rows.push_str(&format!(
                r#"<div class="row">
  <div class="meta">
    <div class="name">{disp}</div>
    <div class="sub">{size_str} · {mime}</div>
  </div>
  <a class="btn" href="{href}">Download</a>
</div>"#
            ));
        }
    }

    if rows.is_empty() {
        rows.push_str(r#"<div class="row"><div class="sub">This folder is empty.</div></div>"#);
    }

    let summary = if dir_count > 0 {
        format!("{dir_count} folder(s) · {file_count} file(s) · {}", format_bytes_human(dir_bytes))
    } else {
        format!("{file_count} file(s) · {} in view", format_bytes_human(dir_bytes))
    };

    let scope_badge = match state.share_kind.as_str() {
        "storage" => "Read-Only Full Storage · Browser Fallback",
        "folder" => "Read-Only Shared Folder · Browser Fallback",
        _ => "Read-Only Local Share · Browser Fallback",
    };

    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>X-Share PC Direct Transfer</title>
<style>
  :root {{ color-scheme: light dark; font-family: "Segoe UI", system-ui, sans-serif; }}
  body {{ margin: 0; background: #f4f7fc; color: #0f172a; padding: 24px; }}
  @media (prefers-color-scheme: dark) {{
    body {{ background: #0b1120; color: #f1f5f9; }}
    .card {{ background: #111827 !important; border-color: #1f2937 !important; }}
    .row {{ border-color: #1f2937 !important; }}
    .sub, .sep {{ color: #94a3b8 !important; }}
    .crumb, .dirlink {{ color: #60a5fa !important; }}
    .btn.sec {{ background: #1e293b !important; color: #f1f5f9 !important; }}
  }}
  .wrap {{ max-width: 820px; margin: 0 auto; }}
  .card {{ background: #fff; border: 1px solid #e2e8f0; border-radius: 18px; padding: 22px; box-shadow: 0 8px 30px rgba(15,23,42,.06); }}
  h1 {{ margin: 0 0 6px; font-size: 22px; }}
  .badge {{ display: inline-block; padding: 4px 10px; border-radius: 999px; background: rgba(16,185,129,.14); color: #059669; font-size: 12px; font-weight: 700; margin-bottom: 12px; }}
  .crumbs {{ margin: 8px 0 6px; font-size: 13px; word-break: break-word; }}
  .crumb {{ color: #2563eb; text-decoration: none; font-weight: 600; }}
  .sep {{ color: #94a3b8; margin: 0 2px; }}
  .sub {{ font-size: 13px; color: #64748b; }}
  .row {{ display: flex; align-items: center; justify-content: space-between; gap: 16px; padding: 13px 0; border-top: 1px solid #e2e8f0; }}
  .meta {{ min-width: 0; flex: 1; }}
  .name {{ font-weight: 600; word-break: break-word; }}
  .dirlink {{ color: #2563eb; text-decoration: none; }}
  .dirlink:hover {{ text-decoration: underline; }}
  .btn {{ text-decoration: none; background: #2563eb; color: #fff; padding: 9px 18px; border-radius: 999px; font-weight: 700; font-size: 13px; white-space: nowrap; }}
  .btn:hover {{ background: #1d4ed8; }}
  .btn.sec {{ background: #e2e8f0; color: #0f172a; }}
</style>
</head>
<body>
<div class="wrap">
  <div class="card">
    <span class="badge">{scope_badge}</span>
    <h1>X-Share PC Direct Transfer</h1>
    <div class="crumbs">{breadcrumbs}</div>
    <div class="sub">{summary} · Resumable byte-range streaming enabled</div>
    <div style="margin-top:16px">{rows}</div>
  </div>
</div>
</body>
</html>"#
    );

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CONTENT_LENGTH, html.len().to_string())
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(html))
        .unwrap()
}

struct RecycledSlice {
    buf: Option<Vec<u8>>,
    len: usize,
    pool: std::sync::mpsc::SyncSender<Vec<u8>>,
}

impl AsRef<[u8]> for RecycledSlice {
    fn as_ref(&self) -> &[u8] {
        self.buf.as_ref().map(|b| &b[..self.len]).unwrap_or(&[])
    }
}

impl Drop for RecycledSlice {
    fn drop(&mut self) {
        if let Some(buf) = self.buf.take() {
            let _ = self.pool.try_send(buf);
        }
    }
}

struct StreamGuard {
    metrics: Arc<Mutex<Metrics>>,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        if let Ok(mut m) = self.metrics.lock() {
            m.active_streams = m.active_streams.saturating_sub(1);
            if m.active_streams == 0 {
                m.speed_bps = 0.0;
            }
        }
    }
}

async fn handle_get_file(
    state: &WebDavState,
    file_meta: DavEntry,
    headers: &HeaderMap,
    force_attachment: bool,
) -> Response<Body> {
    let range_hdr = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok());

    let (start, end, is_partial) = match parse_single_range(range_hdr, file_meta.size) {
        RangeOutcome::Full => (0u64, file_meta.size.saturating_sub(1), false),
        RangeOutcome::Partial(s, e) => (s, e, true),
        RangeOutcome::Unsatisfiable => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{}", file_meta.size))
                .body(Body::empty())
                .unwrap();
        }
    };

    let len = if file_meta.size == 0 {
        0u64
    } else {
        end - start + 1
    };

    let last_mod = httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(file_meta.modified_unix));
    let etag = format!("\"{}-{}\"", file_meta.id, file_meta.size);
    let encoded_name = encode_path_segment(&file_meta.name);
    let disp_kind = if force_attachment { "attachment" } else { "inline" };
    let safe_ascii = file_meta.name.replace('"', "_");
    let content_disp = format!("{disp_kind}; filename=\"{safe_ascii}\"; filename*=UTF-8''{encoded_name}");

    if len == 0 {
        if !is_partial {
            if let Ok(mut m) = state.metrics.lock() {
                m.completed_ids.insert(file_meta.id.clone());
            }
            let peer = state
                .metrics
                .lock()
                .ok()
                .map(|m| m.active_client_ip.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Browser/PC".into());
            state.record_history(
                "download",
                &file_meta.name,
                &format!("Windows PC ({peer})"),
                file_meta.size,
                &format!("PC Direct (HTTP) • /{}", file_meta.rel_path),
            );
        }
        return Response::builder()
            .status(if is_partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
            .header(header::CONTENT_TYPE, safe_header_value(&file_meta.mime_type, "application/octet-stream"))
            .header(header::CONTENT_LENGTH, "0")
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::LAST_MODIFIED, last_mod)
            .header(header::ETAG, etag)
            .header(header::CONTENT_DISPOSITION, content_disp)
            .body(Body::empty())
            .unwrap();
    }

    // Open fresh kernel FD via local filesystem or Android ContentResolver.
    let mut file = match open_entry_file(state, &file_meta).await {
        Ok(f) => f,
        Err(e) => {
            if let Ok(mut m) = state.metrics.lock() {
                m.last_error = Some(e.clone());
            }
            return text_response(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not open file: {e}"));
        }
    };

    // Update live metrics for active stream.
    {
        if let Ok(mut m) = state.metrics.lock() {
            m.active_streams = m.active_streams.saturating_add(1);
            m.active_file = file_meta.name.clone();
            m.current_file_bytes = start;
            m.current_file_size = file_meta.size;
            if m.transfer_started_at.is_none() {
                let now = Instant::now();
                m.transfer_started_at = Some(now);
                m.last_sample_at = Some(now);
                m.last_sample_bytes = m.bytes_transferred;
            }
        }
    }

    let (chunk_tx, chunk_rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(POOL_SLOTS_PER_STREAM);
    let (free_tx, free_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(POOL_SLOTS_PER_STREAM);
    let buf_size = state.buffer_size_bytes;
    for _ in 0..POOL_SLOTS_PER_STREAM {
        let _ = free_tx.send(vec![0u8; buf_size]);
    }

    let metrics = state.metrics.clone();
    let shutdown = state.shutdown.clone();
    let file_id = file_meta.id.clone();
    let file_name = file_meta.name.clone();
    let file_rel = file_meta.rel_path.clone();
    let file_total_size = file_meta.size;
    let state_hist = state.clone();

    tokio::task::spawn_blocking(move || {
        let _guard = StreamGuard { metrics: metrics.clone() };
        if let Err(e) = file.seek(SeekFrom::Start(start)) {
            if let Ok(mut m) = metrics.lock() {
                m.last_error = Some(format!("Seek failed: {e}"));
            }
            let _ = chunk_tx.blocking_send(Err(e));
            return;
        }

        let mut remaining = len;
        let mut streamed_this_req = 0u64;
        let mut completed_to_eof = false;

        while remaining > 0 {
            if shutdown.is_cancelled() || chunk_tx.is_closed() {
                break;
            }

            let mut buf = loop {
                if shutdown.is_cancelled() || chunk_tx.is_closed() {
                    return;
                }
                match free_rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(b) => break b,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            };

            let to_read = (buf.len() as u64).min(remaining) as usize;
            let n = match file.read(&mut buf[..to_read]) {
                Ok(0) => {
                    let _ = free_tx.try_send(buf);
                    completed_to_eof = true;
                    break;
                }
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                    let _ = free_tx.try_send(buf);
                    continue;
                }
                Err(e) => {
                    let _ = free_tx.try_send(buf);
                    if let Ok(mut m) = metrics.lock() {
                        m.last_error = Some(format!("Read error: {e}"));
                    }
                    let _ = chunk_tx.blocking_send(Err(e));
                    return;
                }
            };

            remaining -= n as u64;
            streamed_this_req = streamed_this_req.saturating_add(n as u64);
            if remaining == 0 {
                completed_to_eof = true;
            }

            {
                if let Ok(mut m) = metrics.lock() {
                    m.bytes_transferred = m.bytes_transferred.saturating_add(n as u64);
                    m.current_file_bytes = start.saturating_add(streamed_this_req).min(file_total_size);
                    let now = Instant::now();
                    if let Some(last) = m.last_sample_at {
                        let dt = now.duration_since(last).as_secs_f64();
                        if dt >= 0.15 {
                            let delta = m.bytes_transferred.saturating_sub(m.last_sample_bytes);
                            let instant = delta as f64 / dt;
                            m.speed_bps = if m.speed_bps <= 0.0 {
                                instant
                            } else {
                                m.speed_bps * 0.55 + instant * 0.45
                            };
                            m.last_sample_at = Some(now);
                            m.last_sample_bytes = m.bytes_transferred;
                        }
                    }
                }
            }

            let owner = RecycledSlice {
                buf: Some(buf),
                len: n,
                pool: free_tx.clone(),
            };
            if chunk_tx.blocking_send(Ok(Bytes::from_owner(owner))).is_err() {
                return;
            }
        }

        // Only mark file completed when the request actually streamed through EOF (not partial probes).
        if completed_to_eof && !shutdown.is_cancelled() && end + 1 >= file_total_size {
            let peer = if let Ok(mut m) = metrics.lock() {
                m.completed_ids.insert(file_id);
                if m.active_client_ip.is_empty() {
                    "Browser/PC".to_string()
                } else {
                    m.active_client_ip.clone()
                }
            } else {
                "Browser/PC".to_string()
            };
            state_hist.record_history(
                "download",
                &file_name,
                &format!("Windows PC ({peer})"),
                file_total_size,
                &format!("PC Direct (HTTP) • /{file_rel}"),
            );
        }
    });

    let stream = tokio_stream_from_mpsc(chunk_rx);
    let mut builder = Response::builder()
        .status(if is_partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
        .header(header::CONTENT_TYPE, safe_header_value(&file_meta.mime_type, "application/octet-stream"))
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::LAST_MODIFIED, last_mod)
        .header(header::ETAG, etag)
        .header(header::CONTENT_DISPOSITION, content_disp)
        .header(header::CACHE_CONTROL, "no-store");

    if is_partial {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{}", file_meta.size),
        );
    }

    builder.body(Body::from_stream(stream)).unwrap()
}

struct MpscStream(mpsc::Receiver<Result<Bytes, std::io::Error>>);

impl futures_core::Stream for MpscStream {
    type Item = Result<Bytes, std::io::Error>;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

fn tokio_stream_from_mpsc(rx: mpsc::Receiver<Result<Bytes, std::io::Error>>) -> MpscStream {
    MpscStream(rx)
}

enum RangeOutcome {
    Full,
    Partial(u64, u64),
    Unsatisfiable,
}

fn parse_single_range(header_val: Option<&str>, size: u64) -> RangeOutcome {
    let Some(raw) = header_val else {
        return RangeOutcome::Full;
    };
    let s = raw.trim();
    let Some(spec) = s.strip_prefix("bytes=") else {
        return RangeOutcome::Full;
    };
    let first = spec.split(',').next().unwrap_or("").trim();
    let Some((start_s, end_s)) = first.split_once('-') else {
        return RangeOutcome::Unsatisfiable;
    };
    if size == 0 {
        return RangeOutcome::Unsatisfiable;
    }
    if start_s.is_empty() {
        let suffix: u64 = match end_s.parse() {
            Ok(v) if v > 0 => v,
            _ => return RangeOutcome::Unsatisfiable,
        };
        let start = size.saturating_sub(suffix);
        RangeOutcome::Partial(start, size - 1)
    } else {
        let start: u64 = match start_s.parse() {
            Ok(v) if v < size => v,
            _ => return RangeOutcome::Unsatisfiable,
        };
        let end: u64 = if end_s.is_empty() {
            size - 1
        } else {
            match end_s.parse::<u64>() {
                Ok(v) if v >= start => v.min(size - 1),
                _ => return RangeOutcome::Unsatisfiable,
            }
        };
        RangeOutcome::Partial(start, end)
    }
}

fn verify_auth(headers: &HeaderMap, method: &str, req_uri: &str, state: &WebDavState) -> bool {
    let Some(raw) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let trimmed = raw.trim();
    if let Some(rest) = strip_prefix_ignore_case(trimmed, "Digest ") {
        verify_digest(rest, method, req_uri, state)
    } else if let Some(b64) = strip_prefix_ignore_case(trimmed, "Basic ") {
        verify_basic(b64.trim(), &state.username, &state.password)
    } else {
        false
    }
}

fn verify_digest(params_str: &str, method: &str, req_uri: &str, state: &WebDavState) -> bool {
    let params = parse_auth_params(params_str);
    let user = params.get("username").map(String::as_str).unwrap_or("");
    let realm = params.get("realm").map(String::as_str).unwrap_or("");
    let nonce = params.get("nonce").map(String::as_str).unwrap_or("");
    let uri = params.get("uri").map(String::as_str).unwrap_or(req_uri);
    let response = params.get("response").map(String::as_str).unwrap_or("");
    let qop = params.get("qop").map(String::as_str).unwrap_or("");
    let nc = params.get("nc").map(String::as_str).unwrap_or("");
    let cnonce = params.get("cnonce").map(String::as_str).unwrap_or("");

    if user.as_bytes().ct_eq(state.username.as_bytes()).unwrap_u8() != 1 {
        return false;
    }
    if realm != REALM || nonce != state.nonce {
        return false;
    }

    let ha1 = md5_hex(format!("{}:{}:{}", state.username, REALM, state.password).as_bytes());
    let ha2 = md5_hex(format!("{method}:{uri}").as_bytes());
    let expected = if qop.eq_ignore_ascii_case("auth") {
        md5_hex(format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}").as_bytes())
    } else {
        md5_hex(format!("{ha1}:{nonce}:{ha2}").as_bytes())
    };
    response.to_ascii_lowercase().as_bytes().ct_eq(expected.as_bytes()).unwrap_u8() == 1
}

fn verify_basic(b64: &str, expected_user: &str, expected_pass: &str) -> bool {
    let Some(decoded) = base64_decode(b64) else {
        return false;
    };
    let Ok(creds) = String::from_utf8(decoded) else {
        return false;
    };
    let Some((user, pass)) = creds.split_once(':') else {
        return false;
    };
    let u_ok = user.as_bytes().ct_eq(expected_user.as_bytes()).unwrap_u8() == 1;
    let p_ok = pass.as_bytes().ct_eq(expected_pass.as_bytes()).unwrap_u8() == 1;
    u_ok && p_ok
}

fn parse_auth_params(input: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        let k_start = i;
        while i < chars.len() && chars[i] != '=' && chars[i] != ',' {
            i += 1;
        }
        let key = chars[k_start..i].iter().collect::<String>().trim().to_ascii_lowercase();
        if i >= chars.len() || chars[i] != '=' {
            break;
        }
        i += 1;
        let val = if i < chars.len() && chars[i] == '"' {
            i += 1;
            let mut v = String::new();
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                }
                v.push(chars[i]);
                i += 1;
            }
            if i < chars.len() {
                i += 1;
            }
            v
        } else {
            let v_start = i;
            while i < chars.len() && chars[i] != ',' {
                i += 1;
            }
            chars[v_start..i].iter().collect::<String>().trim().to_string()
        };
        if !key.is_empty() {
            map.insert(key, val);
        }
    }
    map
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn normalize_dav_path(raw: &str) -> Option<String> {
    let decoded = percent_decode_str(raw).decode_utf8().ok()?;
    if decoded.contains('\\') || decoded.contains('\0') || decoded.chars().any(|c| c.is_control()) {
        return None;
    }
    let trimmed = decoded.trim_matches('/');
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        parts.push(seg);
    }
    Some(parts.join("/"))
}

pub fn sanitize_virtual_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        format!("file_{}", Uuid::new_v4().simple())
    } else {
        cleaned
    }
}

fn unique_virtual_name(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let (stem, ext) = match base.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (base, String::new()),
    };
    for n in 1..10_000 {
        let candidate = format!("{stem} ({n}){ext}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    let fallback = format!("{stem}_{}{ext}", Uuid::new_v4().simple());
    used.insert(fallback.clone());
    fallback
}

pub fn is_allowed_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || is_cgnat(v4)
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return mapped.is_loopback()
                    || mapped.is_private()
                    || mapped.is_link_local()
                    || is_cgnat(mapped);
            }
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
        }
    }
}

fn is_cgnat(v4: std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 100 && (64..=127).contains(&o[1])
}

fn encode_path_segment(name: &str) -> String {
    utf8_percent_encode(name, PATH_SEG_ENCODE).to_string()
}

fn encode_rel_path(rel_path: &str) -> String {
    rel_path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(encode_path_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn html_escape(s: &str) -> String {
    xml_escape(s)
}

fn safe_header_value(raw: &str, fallback: &'static str) -> HeaderValue {
    HeaderValue::from_str(raw).unwrap_or_else(|_| HeaderValue::from_static(fallback))
}

fn text_response(status: StatusCode, msg: &str) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(msg.to_string()))
        .unwrap()
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn format_bytes_human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut idx = 0;
    while v >= 1024.0 && idx < UNITS.len() - 1 {
        v /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[idx])
    }
}

fn guess_mime(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "txt" | "log" | "md" => "text/plain; charset=utf-8",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

/// Compact RFC 1321 MD5 implementation used exclusively for HTTP Digest Auth (`qop="auth"`),
/// avoiding any extra external crate dependencies. Verified against RFC 1321 test vectors.
pub fn md5_hex(input: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];

    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = temp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut digest = [0u8; 16];
    digest[0..4].copy_from_slice(&a0.to_le_bytes());
    digest[4..8].copy_from_slice(&b0.to_le_bytes());
    digest[8..12].copy_from_slice(&c0.to_le_bytes());
    digest[12..16].copy_from_slice(&d0.to_le_bytes());
    let mut hex = String::with_capacity(32);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}
