use std::path::{Component, Path, PathBuf};

use crate::BeamDropError;

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validate and normalize a sender-supplied relative path (supports folder trees safely).
///
/// Rejects absolute paths, drive prefixes, `..` traversal, control characters,
/// reserved Windows device names, trailing spaces/dots, and overly long paths.
pub fn sanitize_relative_path(raw: &str) -> Result<PathBuf, BeamDropError> {
    if raw.is_empty() {
        return Err(BeamDropError::InvalidPath("empty file path".into()));
    }
    if raw.len() > 1024 {
        return Err(BeamDropError::InvalidPath("path exceeds 1024 bytes".into()));
    }
    if raw.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(BeamDropError::InvalidPath("path contains control characters".into()));
    }

    // Normalize Windows separators so cross-platform transfers behave identically.
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(BeamDropError::InvalidPath("absolute paths are not allowed".into()));
    }

    let mut clean = PathBuf::new();
    let mut segment_count = 0usize;

    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(BeamDropError::InvalidPath("parent traversal '..' is not allowed".into()));
        }
        if part.len() > 240 {
            return Err(BeamDropError::InvalidPath("path segment too long".into()));
        }
        // Reject Windows drive prefix like "C:" or NTFS alternate streams like "foo:bar".
        if part.contains(':') {
            return Err(BeamDropError::InvalidPath(format!(
                "invalid ':' character in segment '{}'",
                part
            )));
        }
        // Disallow Windows-illegal characters for safe Windows <-> Android round-trips.
        if part
            .chars()
            .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err(BeamDropError::InvalidPath(format!(
                "illegal filename character in '{}'",
                part
            )));
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err(BeamDropError::InvalidPath(format!(
                "segment cannot end with dot or space: '{}'",
                part
            )));
        }
        // Reject Windows reserved device names (with or without extension, e.g. "NUL.txt").
        let stem = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
        if WINDOWS_RESERVED_NAMES.contains(&stem.as_str()) {
            return Err(BeamDropError::InvalidPath(format!(
                "reserved Windows device name: '{}'",
                part
            )));
        }

        // Also disallow hidden BeamDrop internal state/outbox folder collisions.
        if segment_count == 0 && (part == ".beamdrop-incoming" || part == ".beamdrop-outbox") {
            return Err(BeamDropError::InvalidPath(
                "reserved BeamDrop internal directory".into(),
            ));
        }

        clean.push(part);
        segment_count += 1;
        if segment_count > 32 {
            return Err(BeamDropError::InvalidPath("folder nesting depth exceeds limit".into()));
        }
    }

    if segment_count == 0 {
        return Err(BeamDropError::InvalidPath("path resolves to empty name".into()));
    }

    // Double-check every component is Normal.
    for comp in clean.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(BeamDropError::InvalidPath("unexpected path component".into()));
        }
    }

    Ok(clean)
}

/// Convert a sanitized `PathBuf` into a canonical forward-slash display string.
pub fn path_to_slash_string(path: &Path) -> String {
    path.components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

/// Ensure a destination path stays strictly inside `root` and no existing ancestor is a symlink.
pub fn safe_join_inside_root(root: &Path, rel: &Path) -> Result<PathBuf, BeamDropError> {
    let mut current = root.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            return Err(BeamDropError::InvalidPath("non-normal path component".into()));
        };
        current.push(seg);
        if let Ok(meta) = std::fs::symlink_metadata(&current) {
            if meta.file_type().is_symlink() {
                return Err(BeamDropError::InvalidPath(
                    "destination traverses a symlink".into(),
                ));
            }
        }
    }
    Ok(current)
}

/// Choose a non-colliding file path like `photo (1).jpg` if `target` already exists.
pub fn resolve_collision_path(target: &Path) -> PathBuf {
    if !target.exists() {
        return target.to_path_buf();
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = target.extension().and_then(|e| e.to_str());

    for n in 1..=10_000u32 {
        let candidate_name = match ext {
            Some(e) if !e.is_empty() => format!("{} ({}).{}", stem, n, e),
            _ => format!("{} ({})", stem, n),
        };
        let candidate = parent.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }

    parent.join(format!("{}-{}", stem, uuid::Uuid::new_v4()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_nested_paths() {
        let p = sanitize_relative_path("Vacation/2026/photo 01.jpg").unwrap();
        assert_eq!(path_to_slash_string(&p), "Vacation/2026/photo 01.jpg");
        let w = sanitize_relative_path("Folder\\Sub\\doc.pdf").unwrap();
        assert_eq!(path_to_slash_string(&w), "Folder/Sub/doc.pdf");
    }

    #[test]
    fn rejects_traversal_and_reserved_names() {
        for bad in [
            "",
            "/etc/passwd",
            "../secret",
            "a/../../b",
            "C:\\Windows\\System32\\cmd.exe",
            "CON",
            "folder/nul.txt",
            "trailing.",
            "trailing ",
            "bad\0name",
            ".beamdrop-incoming/state.json",
            "file:stream",
        ] {
            assert!(sanitize_relative_path(bad).is_err(), "should reject: {bad}");
        }
    }
}
