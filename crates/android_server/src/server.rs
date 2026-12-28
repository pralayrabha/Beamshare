use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::{
    extract::{DefaultBodyLimit, Multipart, Query, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use shared::{ApiErrorBody, FileEntry, FileExplorerError, AUTH_PIN_HEADER};
use subtle::ConstantTimeEq;
use tokio::io::AsyncWriteExt;
use tower_http::services::ServeFile;
use uuid::Uuid;

use crate::path_guard::{resolve_existing_path, resolve_upload_target, to_relative_posix};

#[derive(Clone)]
pub struct ServerState {
    pub canonical_root: Arc<PathBuf>,
    pub pin: Arc<String>,
    pub stream_token: Arc<String>,
}

impl ServerState {
    pub fn new(canonical_root: PathBuf, pin: String) -> Self {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        Self {
            canonical_root: Arc::new(canonical_root),
            pin: Arc::new(pin),
            stream_token: Arc::new(token),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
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
/// For `/api/download`, also permits the server's random `?token=` so HTML5 `<video>`/`<audio>`/`<img>`
/// tags can stream with HTTP Range seeking without putting the 6-digit PIN in URLs.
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

    let pin_ok = ct_eq_str(&state.pin, supplied_pin);
    let is_download = req.uri().path().ends_with("/download");
    let token_ok = is_download
        && extract_query_token(req.uri().query())
            .map(|t| ct_eq_str(&state.stream_token, &t))
            .unwrap_or(false);

    if !pin_ok && !token_ok {
        return error_response(FileExplorerError::Unauthorized(
            "Missing or invalid X-Auth-Pin header".into(),
        ));
    }

    next.run(req).await
}

/// `GET /health` — minimal unauthenticated liveness check (exposes no file info).
async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

/// `GET /api/stream-token` — returns the session's random streaming token (requires `X-Auth-Pin`).
async fn get_stream_token(State(state): State<ServerState>) -> impl IntoResponse {
    Json(serde_json::json!({ "token": state.stream_token.as_str() }))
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
        let Ok(meta) = item.metadata().await else {
            continue;
        };
        // Skip symlinks that escape the root directory.
        if meta.file_type().is_symlink() {
            if let Ok(canon) = std::fs::canonicalize(&entry_path) {
                if !canon.starts_with(state.canonical_root.as_ref()) {
                    continue;
                }
            } else {
                continue;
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
/// without buffering entire files in RAM.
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

        let mut file = match tokio::fs::File::create(&temp_path).await {
            Ok(f) => f,
            Err(e) => {
                return error_response(FileExplorerError::Io(format!(
                    "Failed to create upload file: {e}"
                )));
            }
        };

        let mut written = 0u64;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    if let Err(e) = file.write_all(&chunk).await {
                        drop(file);
                        let _ = tokio::fs::remove_file(&temp_path).await;
                        return error_response(FileExplorerError::Io(format!(
                            "Failed writing upload chunk: {e}"
                        )));
                    }
                    written = written.saturating_add(chunk.len() as u64);
                }
                Ok(None) => break,
                Err(e) => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&temp_path).await;
                    return error_response(FileExplorerError::BadRequest(format!(
                        "Upload stream interrupted: {e}"
                    )));
                }
            }
        }

        if let Err(e) = file.flush().await {
            drop(file);
            let _ = tokio::fs::remove_file(&temp_path).await;
            return error_response(FileExplorerError::Io(format!(
                "Failed flushing upload file: {e}"
            )));
        }
        drop(file);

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
            modified_timestamp: std::time::SystemTime::now()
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
                // On some filesystems ENOTEMPTY may report as Other; check message safely too.
                let msg = e.to_string();
                if msg.to_lowercase().contains("not empty") {
                    error_response(FileExplorerError::Conflict("Directory is not empty".into()))
                } else {
                    error_response(FileExplorerError::Io(format!("Failed to delete directory: {e}")))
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
        .route("/stream-token", get(get_stream_token))
        .route("/files", get(list_files))
        .route("/download", get(download_file))
        .route("/upload", post(upload_files).layer(DefaultBodyLimit::disable()))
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
