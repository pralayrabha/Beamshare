use std::path::{Path, PathBuf};

use shared::{normalize_rel_path, sanitize_upload_filename, FileExplorerError};

/// Resolves an untrusted relative path to a canonicalized absolute path strictly inside `canonical_root`.
///
/// Rejects `..` traversal, drive letters, null bytes, control chars, and symlink escapes.
pub fn resolve_existing_path(canonical_root: &Path, raw_rel: &str) -> Result<PathBuf, FileExplorerError> {
    let rel = normalize_rel_path(raw_rel)?;
    let candidate = if rel.is_empty() {
        canonical_root.to_path_buf()
    } else {
        canonical_root.join(&rel)
    };

    let canonical_target = std::fs::canonicalize(&candidate).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => FileExplorerError::NotFound(format!("Path not found: {rel}")),
        std::io::ErrorKind::PermissionDenied => {
            FileExplorerError::Unauthorized(format!("Permission denied: {rel}"))
        }
        _ => FileExplorerError::Io(format!("Failed to resolve path: {e}")),
    })?;

    if !canonical_target.starts_with(canonical_root) {
        return Err(FileExplorerError::InvalidPath(
            "Resolved path escapes shared storage root".into(),
        ));
    }

    Ok(canonical_target)
}

/// Resolves an upload target directory and sanitized single filename strictly inside `canonical_root`.
pub fn resolve_upload_target(
    canonical_root: &Path,
    raw_dir_rel: &str,
    raw_filename: &str,
) -> Result<PathBuf, FileExplorerError> {
    let dir_path = resolve_existing_path(canonical_root, raw_dir_rel)?;
    if !dir_path.is_dir() {
        return Err(FileExplorerError::BadRequest(
            "Upload target path is not a directory".into(),
        ));
    }

    let safe_name = sanitize_upload_filename(raw_filename)?;
    let target = dir_path.join(&safe_name);

    // If the target already exists, reject symlinks and confirm containment.
    if let Ok(meta) = std::fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            return Err(FileExplorerError::InvalidPath(
                "Refusing to overwrite a symbolic link".into(),
            ));
        }
        if meta.is_dir() {
            return Err(FileExplorerError::Conflict(format!(
                "A directory named '{safe_name}' already exists"
            )));
        }
        let canonical_existing = std::fs::canonicalize(&target)
            .map_err(|e| FileExplorerError::Io(format!("Failed to verify target path: {e}")))?;
        if !canonical_existing.starts_with(canonical_root) {
            return Err(FileExplorerError::InvalidPath(
                "Upload target escapes shared storage root".into(),
            ));
        }
    }

    Ok(target)
}

/// Computes a POSIX-style relative path from `canonical_root` for JSON `FileEntry.path`.
pub fn to_relative_posix(canonical_root: &Path, abs_path: &Path) -> String {
    let Ok(rel) = abs_path.strip_prefix(canonical_root) else {
        return String::new();
    };
    rel.components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

/// Picks a non-colliding child path inside `dest_dir` (e.g. `video (1).mp4`) strictly inside `canonical_root`.
pub fn unique_target_path(
    canonical_root: &Path,
    dest_dir: &Path,
    raw_name: &str,
) -> Result<PathBuf, FileExplorerError> {
    let safe_name = sanitize_upload_filename(raw_name)?;
    let candidate = dest_dir.join(&safe_name);
    if !candidate.exists() && std::fs::symlink_metadata(&candidate).is_err() {
        return Ok(candidate);
    }

    let p = Path::new(&safe_name);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&safe_name);
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();

    for i in 1..10_000u32 {
        let next_name = format!("{stem} ({i}){ext}");
        let next = dest_dir.join(&next_name);
        if !next.exists() && std::fs::symlink_metadata(&next).is_err() {
            if !dest_dir.starts_with(canonical_root) {
                return Err(FileExplorerError::InvalidPath(
                    "Destination escapes shared storage root".into(),
                ));
            }
            return Ok(next);
        }
    }

    Err(FileExplorerError::Conflict(
        "Too many files with the same name in destination folder".into(),
    ))
}
