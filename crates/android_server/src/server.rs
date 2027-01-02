use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use bytes::Bytes;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use shared::{
    ActivityLogRequest, ApiErrorBody, FileEntry, FileExplorerError, FileHashResponse,
    HandshakeAck, HandshakeInit, MoveCopyRequest, NetworkChoice, ServerHistoryEvent,
    WifiCredentialsPayload, AUTH_PIN_HEADER, FILE_SHA256_HEADER, PROTOCOL_VERSION,
    SESSION_ID_HEADER, SESSION_TOKEN_HEADER,
};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::path_guard::{
    resolve_existing_path, resolve_upload_target, to_relative_posix, unique_target_path,
};
use crate::security::{
    compute_file_sha256_streaming, ct_eq_str, current_capabilities, seal_credentials,
    EphemeralKeyExchange, SessionTokenStore, DEFAULT_SESSION_TTL_SECS,
};

const FAST_COPY_BUF_SIZE: usize = 4 * 1024 * 1024; // 4 MiB local copy buffer
const STREAM_FULL_CHUNK_SIZE: usize = 2 * 1024 * 1024; // 2 MiB chunk halves Android FUSE read overhead
const STREAM_FULL_POOL_SLOTS: usize = 4; // 8 MiB bounded ring per full download/stream
const STREAM_RANGE_CHUNK_SIZE: usize = 1024 * 1024; // 1 MiB chunk for parallel Range downloads
const STREAM_RANGE_POOL_SLOTS: usize = 4; // 4 MiB bounded ring per Range worker (16 MiB for 4 workers)
const UPLOAD_WRITE_BUF_SIZE: usize = 8 * 1024 * 1024; // 8 MiB buffered flash write
const CLIENT_IDLE_TIMEOUT_MS: u64 = 10 * 60 * 1000;
const MAX_SERVER_HISTORY: usize = 500;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_secs() -> u64 {
    now_ms() / 1000
}

fn random_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// Generates a random 6-digit PIN from OS entropy via UUIDv4 with rejection sampling.
pub fn generate_random_pin(avoid: Option<&str>) -> String {
    const LIMIT: u64 = (u64::MAX / 1_000_000) * 1_000_000;
    loop {
        let b = *Uuid::new_v4().as_bytes();
        let val = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        if val >= LIMIT {
            continue;
        }
        let pin = format!("{:06}", val % 1_000_000);
        if avoid.map(|old| old == pin).unwrap_or(false) {
            continue;
        }
        return pin;
    }
}

#[derive(Clone)]
pub struct ServerState {
    pub canonical_root: Arc<PathBuf>,
    pub pin: Arc<RwLock<String>>,
    pub stream_token: Arc<RwLock<String>>,
    pub session_id: Arc<String>,
    pub tls_fp: Arc<String>,
    pub device_name: Arc<String>,
    pub session_tokens: SessionTokenStore,
    pub client_connected: Arc<AtomicBool>,
    pub last_client_ms: Arc<AtomicU64>,
    pub history: Arc<Mutex<Vec<ServerHistoryEvent>>>,
}

impl ServerState {
    pub fn new(canonical_root: PathBuf, pin: String) -> Self {
        Self::with_security(canonical_root, pin, String::new(), "X-Share".to_string())
    }

    pub fn with_security(
        canonical_root: PathBuf,
        pin: String,
        tls_fp: String,
        device_name: String,
    ) -> Self {
        Self {
            canonical_root: Arc::new(canonical_root),
            pin: Arc::new(RwLock::new(pin)),
            stream_token: Arc::new(RwLock::new(random_token())),
            session_id: Arc::new(Uuid::new_v4().simple().to_string()),
            tls_fp: Arc::new(tls_fp),
            device_name: Arc::new(device_name),
            session_tokens: SessionTokenStore::default(),
            client_connected: Arc::new(AtomicBool::new(false)),
            last_client_ms: Arc::new(AtomicU64::new(0)),
            history: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn current_pin(&self) -> String {
        self.pin.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn current_stream_token(&self) -> String {
        self.stream_token
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn rotate_pin_and_disconnect(&self) -> String {
        self.client_connected.store(false, Ordering::Relaxed);
        self.last_client_ms.store(0, Ordering::Relaxed);
        self.session_tokens.revoke_all();
        let next_pin = {
            let old = self.current_pin();
            if old.trim().is_empty() {
                String::new()
            } else {
                let candidate = generate_random_pin(Some(&old));
                if let Ok(mut g) = self.pin.write() {
                    *g = candidate.clone();
                }
                candidate
            }
        };
        if let Ok(mut g) = self.stream_token.write() {
            *g = random_token();
        }
        next_pin
    }

    pub fn record_history(&self, ev: ServerHistoryEvent) {
        if let Ok(mut g) = self.history.lock() {
            g.push(ev);
            if g.len() > MAX_SERVER_HISTORY {
                let extra = g.len() - MAX_SERVER_HISTORY;
                g.drain(0..extra);
            }
        }
    }

    pub fn drain_history(&self) -> Vec<ServerHistoryEvent> {
        self.history
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    pub fn is_client_connected(&self) -> bool {
        if !self.client_connected.load(Ordering::Relaxed) {
            return false;
        }
        let last = self.last_client_ms.load(Ordering::Relaxed);
        if last == 0 {
            return false;
        }
        now_ms().saturating_sub(last) < CLIENT_IDLE_TIMEOUT_MS
    }

    fn mark_connected(&self) {
        self.last_client_ms.store(now_ms(), Ordering::Relaxed);
        self.client_connected.store(true, Ordering::Relaxed);
    }

    fn mark_disconnected(&self) {
        let _ = self.rotate_pin_and_disconnect();
    }
}

#[derive(Debug, Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub token: Option<String>,
}

fn error_response(err: FileExplorerError) -> Response {
    let (status, code) = match &err {
        FileExplorerError::Unauthorized(_) => (StatusCode::UNAUTHORIZED, "unauthorized"),
        FileExplorerError::InvalidPath(_) => (StatusCode::BAD_REQUEST, "invalid_path"),
        FileExplorerError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
        FileExplorerError::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
        FileExplorerError::BadRequest(_) => (StatusCode::BAD_REQUEST, "bad_request"),
        FileExplorerError::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, "io_error"),
        FileExplorerError::Network(_) => (StatusCode::BAD_GATEWAY, "network_error"),
        FileExplorerError::Server(_) => (StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
    };
    (status, Json(ApiErrorBody::new(code, err.to_string()))).into_response()
}

fn extract_query_token(uri_query: Option<&str>) -> Option<String> {
    let q = uri_query?;
    for pair in q.split('&') {
        if let Some(val) = pair.strip_prefix("token=") {
            return Some(val.trim().to_string());
        }
    }
    None
}

/// Constant-time auth middleware protecting `/api/*`.
/// Accepts:
/// 1. Negotiated `X-Session-Token` (bound to `X-Session-Id`) from X25519 handshake,
/// 2. Legacy `X-Auth-Pin` (or open LAN mode when server PIN is empty), or
/// 3. Short-lived `?token=` on `/api/download` for zero-copy external media-player streaming.
async fn auth_pin_middleware(
    State(state): State<ServerState>,
    headers: HeaderMap,
    req: Request,
    next: Next,
) -> Response {
    let supplied_pin = headers
        .get(AUTH_PIN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    let supplied_session_tok = headers
        .get(SESSION_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    let supplied_session_id = headers
        .get(SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");

    let path = req.uri().path();
    let session_tok_ok = !supplied_session_tok.is_empty()
        && state
            .session_tokens
            .validate(supplied_session_id, supplied_session_tok);
    let current_pin = state.current_pin();
    let pin_ok = current_pin.is_empty() || ct_eq_str(&current_pin, supplied_pin);
    let is_download = path.ends_with("/download");
    let token_ok = if is_download {
        let current_tok = state.current_stream_token();
        extract_query_token(req.uri().query())
            .map(|t| ct_eq_str(&current_tok, &t))
            .unwrap_or(false)
    } else {
        false
    };

    if !session_tok_ok && !pin_ok && !token_ok {
        return error_response(FileExplorerError::Unauthorized(
            "Missing or invalid session token / X-Auth-Pin header".into(),
        ));
    }

    if !path.ends_with("/disconnect") {
        state.mark_connected();
    }

    next.run(req).await
}

/// `GET /health` — minimal unauthenticated liveness & public capability descriptor (zero secrets).
async fn health(State(state): State<ServerState>) -> impl IntoResponse {
    let has_tls = !state.tls_fp.is_empty();
    Json(serde_json::json!({
        "status": "ok",
        "session_id": state.session_id.as_str(),
        "protocol": PROTOCOL_VERSION,
        "tls": has_tls,
        "tls_fp": state.tls_fp.as_str(),
        "device": state.device_name.as_str(),
        "platform": crate::mdns::current_platform(),
        "capabilities": current_capabilities(has_tls),
    }))
}

/// `POST /api/handshake` — mutual ephemeral X25519 ECDH + HKDF-SHA256 + ChaCha20-Poly1305
/// session negotiation. Returns an encrypted session bundle containing the pairing token,
/// stream token, and pinned TLS certificate fingerprint.
async fn handshake(
    State(state): State<ServerState>,
    Json(init): Json<HandshakeInit>,
) -> Response {
    let session_id = init.session_id.trim().to_string();
    if session_id.len() < 8 {
        return error_response(FileExplorerError::BadRequest(
            "session_id must be at least 8 characters".into(),
        ));
    }
    let kx = match EphemeralKeyExchange::generate() {
        Ok(k) => k,
        Err(e) => return error_response(FileExplorerError::Server(e)),
    };
    let server_pub_hex = kx.public_hex.clone();
    let (aead_key, pairing_token) = match kx.derive_keys(&init.client_pub_x25519_hex, &session_id) {
        Ok(pair) => pair,
        Err(e) => return error_response(FileExplorerError::BadRequest(e)),
    };

    let expires_unix = state.session_tokens.register(
        session_id.clone(),
        pairing_token.to_string(),
        DEFAULT_SESSION_TTL_SECS,
    );
    state.mark_connected();

    let payload = WifiCredentialsPayload {
        session_id: session_id.clone(),
        pairing_token: pairing_token.to_string(),
        stream_token: state.current_stream_token(),
        ssid: String::new(),
        password: String::new(),
        host_ip: String::new(),
        port: 0,
        tls_fp: state.tls_fp.as_str().to_string(),
        expires_unix,
        network_choice: NetworkChoice::ExistingWifi,
    };
    let encrypted_session = match seal_credentials(&aead_key, &session_id, &payload) {
        Ok(e) => e,
        Err(e) => return error_response(FileExplorerError::Server(e)),
    };
    let has_tls = !state.tls_fp.is_empty();
    let ack = HandshakeAck {
        session_id,
        server_name: state.device_name.as_str().to_string(),
        platform: crate::mdns::current_platform().to_string(),
        server_pub_x25519_hex: server_pub_hex,
        tls_fp: state.tls_fp.as_str().to_string(),
        protocol: PROTOCOL_VERSION,
        expires_unix,
        capabilities: current_capabilities(has_tls),
        encrypted_session,
    };
    Json(ack).into_response()
}

/// `GET /api/file-hash?path=<rel_path>` — streaming 4 MiB SHA-256 digest for post-transfer integrity checks.
async fn file_hash(
    State(state): State<ServerState>,
    Query(query): Query<PathQuery>,
) -> Response {
    let abs_file = match resolve_existing_path(&state.canonical_root, &query.path) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    if !abs_file.is_file() {
        return error_response(FileExplorerError::BadRequest(
            "Requested path is not a regular file".into(),
        ));
    }
    let rel_path = query.path.clone();
    let res = tokio::task::spawn_blocking(move || compute_file_sha256_streaming(&abs_file)).await;
    match res {
        Ok(Ok((size, sha256))) => Json(FileHashResponse {
            path: rel_path,
            size,
            sha256,
        })
        .into_response(),
        Ok(Err(e)) => error_response(FileExplorerError::Io(format!("Hash failed: {e}"))),
        Err(e) => error_response(FileExplorerError::Server(format!("Hash task failed: {e}"))),
    }
}

/// `GET /api/ping` — authenticated heartbeat used by clients to detect server stop / rotation.
async fn ping(State(state): State<ServerState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "session_id": state.session_id.as_str(),
        "protocol": PROTOCOL_VERSION,
        "tls": !state.tls_fp.is_empty(),
    }))
}

/// `GET /api/stream-token` — returns the session's random streaming token.
async fn get_stream_token(State(state): State<ServerState>) -> impl IntoResponse {
    Json(serde_json::json!({ "token": state.current_stream_token() }))
}

/// `POST /api/activity` — records a Live / Download / Move / Upload event on the host's history.
async fn record_activity(
    State(state): State<ServerState>,
    Json(body): Json<ActivityLogRequest>,
) -> impl IntoResponse {
    let action = match body.action.trim().to_ascii_lowercase().as_str() {
        "live" | "stream" => "live",
        "download" => "download",
        "move" => "move",
        "upload" => "upload",
        _ => "action",
    }
    .to_string();
    let peer_name = if body.client_name.trim().is_empty() {
        "Remote Device".to_string()
    } else {
        body.client_name.trim().chars().take(60).collect()
    };
    let file_name: String = body.file_name.trim().chars().take(200).collect();
    let detail: String = body.detail.trim().chars().take(300).collect();
    if !file_name.is_empty() {
        state.record_history(ServerHistoryEvent {
            action,
            file_name,
            peer_name,
            size: body.size,
            detail,
            ts_secs: now_secs(),
        });
    }
    Json(serde_json::json!({ "recorded": true }))
}

/// `POST /api/disconnect` — disconnects the client and auto-rotates the 6-digit pairing PIN.
async fn disconnect(State(state): State<ServerState>) -> impl IntoResponse {
    state.mark_disconnected();
    Json(serde_json::json!({ "disconnected": true }))
}

/// `GET /api/files?path=<rel_path>` — list directory entries as JSON `Vec<FileEntry>`.
async fn list_files(
    State(state): State<ServerState>,
    Query(query): Query<PathQuery>,
) -> Response {
    let abs_dir = match resolve_existing_path(&state.canonical_root, &query.path) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    if !abs_dir.is_dir() {
        return error_response(FileExplorerError::BadRequest(
            "Requested path is not a directory".into(),
        ));
    }

    let mut read_dir = match tokio::fs::read_dir(&abs_dir).await {
        Ok(rd) => rd,
        Err(e) => {
            return error_response(FileExplorerError::Io(format!(
                "Failed to read directory: {e}"
            )));
        }
    };

    let mut entries = Vec::new();
    while let Ok(Some(item)) = read_dir.next_entry().await {
        let name = item.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') && name.ends_with(".uploading") {
            continue;
        }
        let entry_path = item.path();
        let meta = match item.metadata().await {
            Ok(m) => m,
            Err(_) => match tokio::fs::metadata(&entry_path).await {
                Ok(m) => m,
                Err(_) => continue,
            },
        };
        // Skip symlinks that escape the root directory.
        if let Ok(sym) = tokio::fs::symlink_metadata(&entry_path).await {
            if sym.file_type().is_symlink() {
                if let Ok(canon) = std::fs::canonicalize(&entry_path) {
                    if !canon.starts_with(state.canonical_root.as_ref()) {
                        continue;
                    }
                } else {
                    continue;
                }
            }
        }
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let modified_timestamp = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        entries.push(FileEntry {
            name,
            path: to_relative_posix(&state.canonical_root, &entry_path),
            is_dir,
            size,
            modified_timestamp,
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Json(entries).into_response()
}

struct RecycledChunk {
    buf: Option<Vec<u8>>,
    len: usize,
    pool: std::sync::mpsc::SyncSender<Vec<u8>>,
}

impl AsRef<[u8]> for RecycledChunk {
    fn as_ref(&self) -> &[u8] {
        self.buf.as_ref().map(|b| &b[..self.len]).unwrap_or(&[])
    }
}

impl Drop for RecycledChunk {
    fn drop(&mut self) {
        if let Some(buf) = self.buf.take() {
            let _ = self.pool.try_send(buf);
        }
    }
}

struct DownloadMpscStream(mpsc::Receiver<Result<Bytes, io::Error>>);

impl futures_core::Stream for DownloadMpscStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

enum ByteRange {
    Full,
    Partial(u64, u64),
    Unsatisfiable,
}

fn parse_byte_range(header_val: Option<&str>, size: u64) -> ByteRange {
    let Some(raw) = header_val else {
        return ByteRange::Full;
    };
    let s = raw.trim();
    let Some(spec) = s.strip_prefix("bytes=") else {
        return ByteRange::Full;
    };
    let first = spec.split(',').next().unwrap_or("").trim();
    let Some((start_s, end_s)) = first.split_once('-') else {
        return ByteRange::Unsatisfiable;
    };
    if size == 0 {
        return ByteRange::Unsatisfiable;
    }
    if start_s.is_empty() {
        let Ok(suffix) = end_s.parse::<u64>() else {
            return ByteRange::Unsatisfiable;
        };
        if suffix == 0 {
            return ByteRange::Unsatisfiable;
        }
        ByteRange::Partial(size.saturating_sub(suffix), size - 1)
    } else {
        let Ok(start) = start_s.parse::<u64>() else {
            return ByteRange::Unsatisfiable;
        };
        if start >= size {
            return ByteRange::Unsatisfiable;
        }
        let end = if end_s.is_empty() {
            size - 1
        } else {
            match end_s.parse::<u64>() {
                Ok(e) if e >= start => e.min(size - 1),
                _ => return ByteRange::Unsatisfiable,
            }
        };
        ByteRange::Partial(start, end)
    }
}

fn guess_content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "3gp" => "video/3gpp",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "m4a" | "aac" => "audio/mp4",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "pdf" => "application/pdf",
        "txt" | "md" | "log" | "csv" => "text/plain; charset=utf-8",
        "json" => "application/json",
        "html" | "htm" => "text/html; charset=utf-8",
        "xml" => "application/xml",
        "zip" => "application/zip",
        "apk" => "application/vnd.android.package-archive",
        _ => "application/octet-stream",
    }
}

/// `GET /api/download?path=<rel_path>` — pipelined zero-allocation file streamer
/// using a dedicated `std::fs::File` read-ahead thread + 8x1 MiB recycled buffer ring
/// so disk/FUSE reads and TCP/TLS sends run 100% in parallel. Supports HTTP Range (`206`).
async fn download_file(
    State(state): State<ServerState>,
    Query(query): Query<PathQuery>,
    req: Request,
) -> Response {
    let abs_file = match resolve_existing_path(&state.canonical_root, &query.path) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    let meta = match std::fs::metadata(&abs_file) {
        Ok(m) if m.is_file() => m,
        Ok(_) => {
            return error_response(FileExplorerError::BadRequest(
                "Requested path is not a regular file".into(),
            ));
        }
        Err(e) => {
            return error_response(FileExplorerError::Io(format!("Failed to stat file: {e}")));
        }
    };

    let total_size = meta.len();
    let method = req.method().clone();
    let range_hdr = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok());
    let (start, end, is_partial) = match parse_byte_range(range_hdr, total_size) {
        ByteRange::Full => (0u64, total_size.saturating_sub(1), false),
        ByteRange::Partial(s, e) => (s, e, true),
        ByteRange::Unsatisfiable => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{total_size}"))
                .header(header::ACCEPT_RANGES, "bytes")
                .body(Body::empty())
                .unwrap();
        }
    };
    let len = if total_size == 0 {
        0u64
    } else {
        end - start + 1
    };

    let content_type = guess_content_type(&abs_file);
    let last_modified = meta
        .modified()
        .ok()
        .map(httpdate::fmt_http_date);
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let etag = format!("\"{total_size}-{mtime_secs}\"");

    let mut builder = Response::builder()
        .status(if is_partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, "no-store");
    if let Some(lm) = last_modified {
        builder = builder.header(header::LAST_MODIFIED, lm);
    }
    if is_partial {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{total_size}"),
        );
    }

    if method == Method::HEAD || len == 0 {
        return builder.body(Body::empty()).unwrap();
    }

    let mut file = match std::fs::File::open(&abs_file) {
        Ok(f) => f,
        Err(e) => {
            return error_response(FileExplorerError::Io(format!("Failed to open file: {e}")));
        }
    };
    if start > 0 {
        if let Err(e) = file.seek(SeekFrom::Start(start)) {
            return error_response(FileExplorerError::Io(format!("Failed to seek file: {e}")));
        }
    }

    let (chunk_size, pool_slots) = if is_partial {
        (STREAM_RANGE_CHUNK_SIZE, STREAM_RANGE_POOL_SLOTS)
    } else {
        (STREAM_FULL_CHUNK_SIZE, STREAM_FULL_POOL_SLOTS)
    };
    let (chunk_tx, chunk_rx) = mpsc::channel::<Result<Bytes, io::Error>>(pool_slots);
    let (free_tx, free_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(pool_slots);
    for _ in 0..pool_slots {
        let _ = free_tx.send(vec![0u8; chunk_size]);
    }

    tokio::task::spawn_blocking(move || {
        let mut remaining = len;
        let mut first_chunk = true;
        while remaining > 0 {
            if chunk_tx.is_closed() {
                return;
            }
            let mut buf = loop {
                if chunk_tx.is_closed() {
                    return;
                }
                match free_rx.recv_timeout(Duration::from_millis(150)) {
                    Ok(b) => break b,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            };
            let to_read = (buf.len() as u64).min(remaining) as usize;
            let mut filled = 0usize;
            while filled < to_read {
                if chunk_tx.is_closed() {
                    let _ = free_tx.try_send(buf);
                    return;
                }
                match file.read(&mut buf[filled..to_read]) {
                    Ok(0) => break,
                    Ok(n) => {
                        filled += n;
                        // Ship the first chunk promptly for low time-to-first-byte on video streams.
                        if first_chunk {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = free_tx.try_send(buf);
                        let _ = chunk_tx.blocking_send(Err(e));
                        return;
                    }
                }
            }
            first_chunk = false;
            if filled == 0 {
                let _ = free_tx.try_send(buf);
                return;
            }
            remaining -= filled as u64;
            let owner = RecycledChunk {
                buf: Some(buf),
                len: filled,
                pool: free_tx.clone(),
            };
            if chunk_tx.blocking_send(Ok(Bytes::from_owner(owner))).is_err() {
                return;
            }
        }
    });

    builder
        .body(Body::from_stream(DownloadMpscStream(chunk_rx)))
        .unwrap()
}

/// `POST /api/upload?path=<rel_path>` — streams multipart file uploads directly to disk
/// via a 2 MiB `BufWriter` without buffering entire files in RAM.
async fn upload_files(
    State(state): State<ServerState>,
    Query(query): Query<PathQuery>,
    mut multipart: Multipart,
) -> Response {
    let mut uploaded = Vec::new();

    while let Some(mut field) = match multipart.next_field().await {
        Ok(f) => f,
        Err(e) => {
            return error_response(FileExplorerError::BadRequest(format!(
                "Invalid multipart upload: {e}"
            )));
        }
    } {
        let Some(raw_name) = field.file_name().map(str::to_string) else {
            continue;
        };
        let target_path = match resolve_upload_target(&state.canonical_root, &query.path, &raw_name)
        {
            Ok(p) => p,
            Err(e) => return error_response(e),
        };

        let temp_name = format!(
            ".{}.{}.uploading",
            target_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file"),
            Uuid::new_v4().simple()
        );
        let temp_path = target_path
            .parent()
            .unwrap_or_else(|| state.canonical_root.as_ref())
            .join(temp_name);

        let raw_file = match tokio::fs::File::create(&temp_path).await {
            Ok(f) => f,
            Err(e) => {
                return error_response(FileExplorerError::Io(format!(
                    "Failed to create upload file: {e}"
                )));
            }
        };
        let mut writer = BufWriter::with_capacity(UPLOAD_WRITE_BUF_SIZE, raw_file);

        let mut hasher = Sha256::new();
        let mut written = 0u64;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    hasher.update(&chunk);
                    if let Err(e) = writer.write_all(&chunk).await {
                        drop(writer);
                        let _ = tokio::fs::remove_file(&temp_path).await;
                        return error_response(FileExplorerError::Io(format!(
                            "Failed writing upload chunk: {e}"
                        )));
                    }
                    written = written.saturating_add(chunk.len() as u64);
                }
                Ok(None) => break,
                Err(e) => {
                    drop(writer);
                    let _ = tokio::fs::remove_file(&temp_path).await;
                    return error_response(FileExplorerError::BadRequest(format!(
                        "Upload stream interrupted: {e}"
                    )));
                }
            }
        }
        let last_digest = hex::encode(hasher.finalize());

        if let Err(e) = writer.flush().await {
            drop(writer);
            let _ = tokio::fs::remove_file(&temp_path).await;
            return error_response(FileExplorerError::Io(format!(
                "Failed flushing upload file: {e}"
            )));
        }
        drop(writer);

        if let Err(e) = tokio::fs::rename(&temp_path, &target_path).await {
            let _ = tokio::fs::remove_file(&temp_path).await;
            return error_response(FileExplorerError::Io(format!(
                "Failed finalizing uploaded file: {e}"
            )));
        }

        let name = target_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or(raw_name);
        uploaded.push((
            FileEntry {
                name,
                path: to_relative_posix(&state.canonical_root, &target_path),
                is_dir: false,
                size: written,
                modified_timestamp: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            },
            last_digest,
        ));
    }

    if uploaded.is_empty() {
        return error_response(FileExplorerError::BadRequest(
            "No file fields found in multipart upload".into(),
        ));
    }

    let last_sha = uploaded
        .last()
        .map(|(_, d)| d.clone())
        .unwrap_or_default();
    let entries: Vec<FileEntry> = uploaded.into_iter().map(|(e, _)| e).collect();
    let mut resp = (StatusCode::CREATED, Json(entries)).into_response();
    if let Ok(hv) = HeaderValue::from_str(&last_sha) {
        resp.headers_mut().insert(FILE_SHA256_HEADER, hv);
    }
    resp
}

fn fast_copy_file(src: &Path, dst: &Path) -> io::Result<u64> {
    let mut reader = fs::File::open(src)?;
    let mut writer = fs::File::create(dst)?;
    let mut buf = vec![0u8; FAST_COPY_BUF_SIZE];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        total += n as u64;
    }
    writer.flush()?;
    Ok(total)
}

fn copy_recursive_safe(root: &Path, src: &Path, dst: &Path) -> Result<u64, FileExplorerError> {
    let meta = fs::symlink_metadata(src)
        .map_err(|e| FileExplorerError::Io(format!("Failed reading source: {e}")))?;
    if meta.file_type().is_symlink() {
        let canon = fs::canonicalize(src)
            .map_err(|e| FileExplorerError::InvalidPath(format!("Invalid symlink: {e}")))?;
        if !canon.starts_with(root) {
            return Err(FileExplorerError::InvalidPath(
                "Refusing to copy symlink escaping shared root".into(),
            ));
        }
        return copy_recursive_safe(root, &canon, dst);
    }

    if meta.is_file() {
        let copied = fast_copy_file(src, dst)
            .map_err(|e| FileExplorerError::Io(format!("Copy failed: {e}")))?;
        return Ok(copied);
    }

    fs::create_dir_all(dst)
        .map_err(|e| FileExplorerError::Io(format!("Failed creating destination folder: {e}")))?;
    let mut total = 0u64;
    for item in fs::read_dir(src)
        .map_err(|e| FileExplorerError::Io(format!("Failed reading source folder: {e}")))?
    {
        let entry = item.map_err(|e| FileExplorerError::Io(e.to_string()))?;
        let child_src = entry.path();
        let child_dst = dst.join(entry.file_name());
        total = total.saturating_add(copy_recursive_safe(root, &child_src, &child_dst)?);
    }
    Ok(total)
}

fn build_file_entry(root: &Path, abs: &Path) -> Result<FileEntry, FileExplorerError> {
    let meta = fs::metadata(abs)
        .map_err(|e| FileExplorerError::Io(format!("Failed reading entry metadata: {e}")))?;
    let is_dir = meta.is_dir();
    Ok(FileEntry {
        name: abs
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        path: to_relative_posix(root, abs),
        is_dir,
        size: if is_dir { 0 } else { meta.len() },
        modified_timestamp: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0),
    })
}

/// `POST /api/move` — fast server-side move (instant rename when on same filesystem, 4 MiB buffered fallback).
async fn move_entry(
    State(state): State<ServerState>,
    Json(body): Json<MoveCopyRequest>,
) -> Response {
    let src_abs = match resolve_existing_path(&state.canonical_root, &body.src) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    if src_abs == *state.canonical_root {
        return error_response(FileExplorerError::BadRequest(
            "Cannot move the shared root directory".into(),
        ));
    }

    let dest_dir_abs = match resolve_existing_path(&state.canonical_root, &body.dest_dir) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    if !dest_dir_abs.is_dir() {
        return error_response(FileExplorerError::BadRequest(
            "Destination path is not a directory".into(),
        ));
    }
    if src_abs.is_dir() && dest_dir_abs.starts_with(&src_abs) {
        return error_response(FileExplorerError::BadRequest(
            "Cannot move a folder into itself or a subfolder".into(),
        ));
    }

    if src_abs.parent() == Some(dest_dir_abs.as_path()) {
        return match build_file_entry(&state.canonical_root, &src_abs) {
            Ok(entry) => Json(entry).into_response(),
            Err(e) => error_response(e),
        };
    }

    let name = src_abs
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = match unique_target_path(&state.canonical_root, &dest_dir_abs, &name) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };

    let root_c = state.canonical_root.clone();
    let src_c = src_abs.clone();
    let dst_c = target.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<FileEntry, FileExplorerError> {
        if fs::rename(&src_c, &dst_c).is_err() {
            copy_recursive_safe(&root_c, &src_c, &dst_c)?;
            if src_c.is_dir() {
                fs::remove_dir_all(&src_c)
                    .map_err(|e| FileExplorerError::Io(format!("Failed removing source: {e}")))?;
            } else {
                fs::remove_file(&src_c)
                    .map_err(|e| FileExplorerError::Io(format!("Failed removing source: {e}")))?;
            }
        }
        build_file_entry(&root_c, &dst_c)
    })
    .await;

    match res {
        Ok(Ok(entry)) => Json(entry).into_response(),
        Ok(Err(e)) => error_response(e),
        Err(e) => error_response(FileExplorerError::Server(format!("Move task failed: {e}"))),
    }
}

/// `POST /api/copy` — fast server-side copy (4 MiB buffered I/O, supports files & recursive folders).
async fn copy_entry(
    State(state): State<ServerState>,
    Json(body): Json<MoveCopyRequest>,
) -> Response {
    let src_abs = match resolve_existing_path(&state.canonical_root, &body.src) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    if src_abs == *state.canonical_root {
        return error_response(FileExplorerError::BadRequest(
            "Cannot copy the shared root directory".into(),
        ));
    }

    let dest_dir_abs = match resolve_existing_path(&state.canonical_root, &body.dest_dir) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    if !dest_dir_abs.is_dir() {
        return error_response(FileExplorerError::BadRequest(
            "Destination path is not a directory".into(),
        ));
    }
    if src_abs.is_dir() && dest_dir_abs.starts_with(&src_abs) {
        return error_response(FileExplorerError::BadRequest(
            "Cannot copy a folder into itself or a subfolder".into(),
        ));
    }

    let name = src_abs
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = match unique_target_path(&state.canonical_root, &dest_dir_abs, &name) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };

    let root_c = state.canonical_root.clone();
    let src_c = src_abs.clone();
    let dst_c = target.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<FileEntry, FileExplorerError> {
        copy_recursive_safe(&root_c, &src_c, &dst_c)?;
        build_file_entry(&root_c, &dst_c)
    })
    .await;

    match res {
        Ok(Ok(entry)) => (StatusCode::CREATED, Json(entry)).into_response(),
        Ok(Err(e)) => error_response(e),
        Err(e) => error_response(FileExplorerError::Server(format!("Copy task failed: {e}"))),
    }
}

/// `DELETE /api/delete?path=<rel_path>` — deletes a file or an empty directory.
async fn delete_entry(
    State(state): State<ServerState>,
    Query(query): Query<PathQuery>,
) -> Response {
    let abs_target = match resolve_existing_path(&state.canonical_root, &query.path) {
        Ok(p) => p,
        Err(e) => return error_response(e),
    };
    if abs_target == *state.canonical_root {
        return error_response(FileExplorerError::BadRequest(
            "Cannot delete the shared root directory".into(),
        ));
    }

    if abs_target.is_dir() {
        match tokio::fs::remove_dir(&abs_target).await {
            Ok(()) => Json(serde_json::json!({ "deleted": true })).into_response(),
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => error_response(
                FileExplorerError::Conflict("Directory is not empty".into()),
            ),
            Err(e) => {
                let msg = e.to_string();
                if msg.to_lowercase().contains("not empty") {
                    error_response(FileExplorerError::Conflict("Directory is not empty".into()))
                } else {
                    error_response(FileExplorerError::Io(format!(
                        "Failed to delete directory: {e}"
                    )))
                }
            }
        }
    } else {
        match tokio::fs::remove_file(&abs_target).await {
            Ok(()) => Json(serde_json::json!({ "deleted": true })).into_response(),
            Err(e) => error_response(FileExplorerError::Io(format!("Failed to delete file: {e}"))),
        }
    }
}

/// Builds the Axum router with PIN auth middleware on `/api/*` and streaming upload limit disabled.
pub fn build_router(state: ServerState) -> Router {
    let api = Router::new()
        .route("/ping", get(ping))
        .route("/stream-token", get(get_stream_token))
        .route("/activity", post(record_activity))
        .route("/disconnect", post(disconnect))
        .route("/files", get(list_files))
        .route("/file-hash", get(file_hash))
        .route("/download", get(download_file))
        .route("/upload", post(upload_files).layer(DefaultBodyLimit::disable()))
        .route("/move", post(move_entry))
        .route("/copy", post(copy_entry))
        .route("/delete", delete(delete_entry))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_pin_middleware,
        ));

    Router::new()
        .route("/health", get(health))
        .route("/api/handshake", post(handshake))
        .nest("/api", api)
        .with_state(state)
}
