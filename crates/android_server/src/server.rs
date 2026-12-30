use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    extract::{DefaultBodyLimit, Multipart, Query, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use shared::{
    ActivityLogRequest, ApiErrorBody, FileEntry, FileExplorerError, MoveCopyRequest,
    ServerHistoryEvent, AUTH_PIN_HEADER,
};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncWriteExt, BufWriter};
use tower_http::services::ServeFile;
use uuid::Uuid;

use crate::path_guard::{
    resolve_existing_path, resolve_upload_target, to_relative_posix, unique_target_path,
};

const FAST_COPY_BUF_SIZE: usize = 4 * 1024 * 1024; // 4 MiB streaming buffer
const UPLOAD_WRITE_BUF_SIZE: usize = 2 * 1024 * 1024; // 2 MiB buffered flash write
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
    pub client_connected: Arc<AtomicBool>,
    pub last_client_ms: Arc<AtomicU64>,
    pub history: Arc<Mutex<Vec<ServerHistoryEvent>>>,
}

impl ServerState {
    pub fn new(canonical_root: PathBuf, pin: String) -> Self {
        Self {
            canonical_root: Arc::new(canonical_root),
            pin: Arc::new(RwLock::new(pin)),
            stream_token: Arc::new(RwLock::new(random_token())),
            session_id: Arc::new(Uuid::new_v4().simple().to_string()),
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

fn ct_eq_str(expected: &str, supplied: &str) -> bool {
    let e = expected.as_bytes();
    let s = supplied.as_bytes();
    e.len() == s.len() && bool::from(e.ct_eq(s))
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

/// Constant-time `X-Auth-Pin` verification middleware protecting every `/api/*` endpoint.
/// For `/api/download`, also permits the server's random `?token=` so media players / tags
/// can stream with HTTP Range seeking without putting the 6-digit PIN in URLs.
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

    let path = req.uri().path();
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

    if !pin_ok && !token_ok {
        return error_response(FileExplorerError::Unauthorized(
            "Missing or invalid X-Auth-Pin header".into(),
        ));
    }

    if !path.ends_with("/disconnect") {
        state.mark_connected();
    }

    next.run(req).await
}

/// `GET /health` — minimal unauthenticated liveness check exposing only server session_id.
async fn health(State(state): State<ServerState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "status": "ok",
        "session_id": state.session_id.as_str(),
    }))
}

/// `GET /api/ping` — authenticated heartbeat used by clients to detect server stop / PIN rotation.
async fn ping(State(state): State<ServerState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "session_id": state.session_id.as_str(),
    }))
}

/// `GET /api/stream-token` — returns the session's random streaming token (requires `X-Auth-Pin`).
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

/// `GET /api/download?path=<rel_path>` — streams files via `tower_http::services::ServeFile`
/// (with automatic HTTP Range / `206 Partial Content` support for video scrubbing).
async fn download_file(
    State(state): State<ServerState>,
    Query(query): Query<PathQuery>,
    req: Request,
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

    let mut service = ServeFile::new(&abs_file);
    match service.try_call(req).await {
        Ok(res) => res.into_response(),
        Err(e) => error_response(FileExplorerError::Io(format!("Failed to stream file: {e}"))),
    }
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

        let mut written = 0u64;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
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
        uploaded.push(FileEntry {
            name,
            path: to_relative_posix(&state.canonical_root, &target_path),
            is_dir: false,
            size: written,
            modified_timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        });
    }

    if uploaded.is_empty() {
        return error_response(FileExplorerError::BadRequest(
            "No file fields found in multipart upload".into(),
        ));
    }

    (StatusCode::CREATED, Json(uploaded)).into_response()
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
        .nest("/api", api)
        .with_state(state)
}
