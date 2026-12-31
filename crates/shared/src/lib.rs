use serde::{Deserialize, Serialize};
use thiserror::Error;

/// mDNS / DNS-SD service type broadcast by the Android server and discovered by the Windows client.
pub const SERVICE_TYPE: &str = "_xshare._tcp.local.";

/// Default HTTP port for the local-network file explorer server.
pub const DEFAULT_PORT: u16 = 8080;

/// UDP port used for LAN / mobile-hotspot broadcast beacons and discovery probes alongside mDNS.
pub const DISCOVERY_UDP_PORT: u16 = 47899;

/// HTTP header carrying the 6-digit pairing PIN on every `/api/*` request.
pub const AUTH_PIN_HEADER: &str = "X-Auth-Pin";

/// Represents a single file or directory entry returned by `GET /api/files`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    /// POSIX-style path relative to the shared storage root (no leading slash).
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// Unix epoch timestamp in seconds (0 if unavailable).
    pub modified_timestamp: u64,
}

/// Request body for `POST /api/move` and `POST /api/copy`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveCopyRequest {
    pub src: String,
    pub dest_dir: String,
}

/// Request body for `POST /api/activity` sent by connected clients so the host logs actions too.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityLogRequest {
    /// "live" | "download" | "move" | "upload"
    pub action: String,
    pub file_name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub client_name: String,
    #[serde(default)]
    pub detail: String,
}

/// History entry recorded on the host server for draining into desktop/Android host history UIs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerHistoryEvent {
    pub action: String,
    pub file_name: String,
    pub peer_name: String,
    pub size: u64,
    pub detail: String,
    pub ts_secs: u64,
}

/// Structured error payload returned by `/api/*` HTTP endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiErrorBody {
    pub code: String,
    pub message: String,
}

impl ApiErrorBody {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Shared domain error type for both the Android server and Windows client.
#[derive(Debug, Clone, Serialize, Deserialize, Error)]
#[serde(tag = "kind", content = "message", rename_all = "snake_case")]
pub enum FileExplorerError {
    #[error("Unauthorized: {0}")]
    Unauthorized(String),
    #[error("Invalid path: {0}")]
    InvalidPath(String),
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Conflict: {0}")]
    Conflict(String),
    #[error("Bad request: {0}")]
    BadRequest(String),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("Network error: {0}")]
    Network(String),
    #[error("Server error: {0}")]
    Server(String),
}

/// Normalize and strictly validate a relative POSIX path.
///
/// Rejects null bytes, control characters, parent directory traversal (`..`),
/// drive letters / colons, and absolute path prefixes when `allow_empty` is respected.
pub fn normalize_rel_path(raw: &str) -> Result<String, FileExplorerError> {
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim();
    if trimmed.is_empty() || trimmed == "/" || trimmed == "." {
        return Ok(String::new());
    }
    if trimmed.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(FileExplorerError::InvalidPath(
            "control characters are not allowed".into(),
        ));
    }

    let stripped = trimmed.trim_start_matches('/');
    let mut parts = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(FileExplorerError::InvalidPath(
                "parent directory traversal ('..') is forbidden".into(),
            ));
        }
        if seg.contains(':') {
            return Err(FileExplorerError::InvalidPath(
                "drive prefixes or colons are not allowed".into(),
            ));
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

/// Validate a single uploaded filename (no path separators, traversal, or control chars).
pub fn sanitize_upload_filename(raw: &str) -> Result<String, FileExplorerError> {
    let name = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches(['.', ' ']);
    if name.is_empty() || name == "." || name == ".." {
        return Err(FileExplorerError::InvalidPath("empty or invalid filename".into()));
    }
    if name.chars().any(|c| {
        c == '\0'
            || c.is_control()
            || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    }) {
        return Err(FileExplorerError::InvalidPath(
            "filename contains forbidden characters".into(),
        ));
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_valid_paths_and_blocks_traversal() {
        assert_eq!(normalize_rel_path("").unwrap(), "");
        assert_eq!(normalize_rel_path("/DCIM/Camera/").unwrap(), "DCIM/Camera");
        assert_eq!(normalize_rel_path("Download\\docs\\a.pdf").unwrap(), "Download/docs/a.pdf");
        assert!(normalize_rel_path("../etc/passwd").is_err());
        assert!(normalize_rel_path("DCIM/../../secret").is_err());
        assert!(normalize_rel_path("C:/Windows/System32").is_err());
        assert!(normalize_rel_path("bad\0name").is_err());
    }

    #[test]
    fn sanitizes_upload_filenames() {
        assert_eq!(sanitize_upload_filename("photo.jpg").unwrap(), "photo.jpg");
        assert_eq!(sanitize_upload_filename("../../evil.sh").unwrap(), "evil.sh");
        assert!(sanitize_upload_filename("..").is_err());
        assert!(sanitize_upload_filename("bad:name.txt").is_err());
    }
}
