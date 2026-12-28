use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::BeamshareError;

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectedFile {
    pub id: String,
    pub name: String,
    pub rel_path: String,
    pub size: u64,
    pub mime_type: String,
    pub file_type: String,
    #[serde(default)]
    pub disk_path: String,
}

/// Inspect one or more local file or folder paths and expand into a flat transfer manifest.
pub fn inspect_paths(paths: &[PathBuf]) -> Result<Vec<SelectedFile>, BeamshareError> {
    let mut out = Vec::new();
    for path in paths {
        let meta = std::fs::metadata(path)
            .map_err(|e| BeamshareError::NotFound(format!("{:?}: {}", path, e)))?;
        if meta.is_file() {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| BeamshareError::InvalidPath("invalid file name".into()))?
                .to_string();
            let mime = mime_guess::from_path(&name)
                .first_or_octet_stream()
                .to_string();
            out.push(SelectedFile {
                id: Uuid::new_v4().to_string(),
                file_type: friendly_file_type(&name, &mime),
                name: name.clone(),
                rel_path: name,
                size: meta.len(),
                mime_type: mime,
                disk_path: path.display().to_string(),
            });
        } else if meta.is_dir() {
            let root_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("folder")
                .to_string();
            let collected = collect_files_recursive(path)?;
            for (rel, full) in collected {
                let fm = std::fs::metadata(&full)
                    .map_err(|e| BeamshareError::Io(e.to_string()))?;
                let name = full
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file")
                    .to_string();
                let rel_slash = format!("{}/{}", root_name, path_to_slash_string(&rel));
                let mime = mime_guess::from_path(&name)
                    .first_or_octet_stream()
                    .to_string();
                out.push(SelectedFile {
                    id: Uuid::new_v4().to_string(),
                    file_type: friendly_file_type(&name, &mime),
                    name,
                    rel_path: rel_slash,
                    size: fm.len(),
                    mime_type: mime,
                    disk_path: full.display().to_string(),
                });
            }
        }
    }
    if out.is_empty() {
        return Err(BeamshareError::BadRequest("No readable files selected".into()));
    }
    Ok(out)
}

pub fn friendly_file_type(name: &str, mime: &str) -> String {
    if mime.starts_with("image/") {
        return "Image".to_string();
    }
    if mime.starts_with("video/") {
        return "Video".to_string();
    }
    if mime.starts_with("audio/") {
        return "Audio".to_string();
    }
    if mime == "application/pdf" {
        return "PDF".to_string();
    }
    if mime.contains("zip") || mime.contains("tar") || mime.contains("compressed") || mime.contains("7z") {
        return "Archive".to_string();
    }
    if mime.starts_with("text/") || mime.contains("json") || mime.contains("xml") {
        return "Document".to_string();
    }
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
        .filter(|e| !e.is_empty() && e.len() <= 8)
        .unwrap_or_else(|| "File".to_string())
}

pub fn collect_files_recursive(root: &Path) -> Result<Vec<(PathBuf, PathBuf)>, BeamshareError> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| BeamshareError::Io(format!("read_dir {:?}: {}", dir, e)))?;
        for entry in entries {
            let entry = entry.map_err(|e| BeamshareError::Io(e.to_string()))?;
            let path = entry.path();
            let ft = entry
                .file_type()
                .map_err(|e| BeamshareError::Io(e.to_string()))?;
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| BeamshareError::InvalidPath(e.to_string()))?
                    .to_path_buf();
                out.push((rel, path));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Strictly validate a sender-provided relative path to prevent traversal & Windows reserved names.
pub fn sanitize_relative_path(raw: &str) -> Result<PathBuf, BeamshareError> {
    if raw.is_empty() || raw.len() > 1024 {
        return Err(BeamshareError::InvalidPath("invalid path length".into()));
    }
    if raw.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(BeamshareError::InvalidPath("control characters in path".into()));
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(BeamshareError::InvalidPath("absolute path rejected".into()));
    }
    let mut clean = PathBuf::new();
    let mut count = 0usize;
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(BeamshareError::InvalidPath("parent traversal rejected".into()));
        }
        if part.len() > 240 || part.contains(':') {
            return Err(BeamshareError::InvalidPath("invalid path segment".into()));
        }
        if part.chars().any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*')) {
            return Err(BeamshareError::InvalidPath("illegal filename character".into()));
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err(BeamshareError::InvalidPath("trailing dot or space rejected".into()));
        }
        let stem = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
        if WINDOWS_RESERVED_NAMES.contains(&stem.as_str()) {
            return Err(BeamshareError::InvalidPath("reserved Windows filename".into()));
        }
        if count == 0 && part == ".beamshare-partial" {
            return Err(BeamshareError::InvalidPath("reserved internal directory".into()));
        }
        clean.push(part);
        count += 1;
        if count > 32 {
            return Err(BeamshareError::InvalidPath("path too deeply nested".into()));
        }
    }
    if count == 0 {
        return Err(BeamshareError::InvalidPath("empty sanitized path".into()));
    }
    Ok(clean)
}

pub fn path_to_slash_string(path: &Path) -> String {
    path.components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect::<Vec<_>>()
        .join("/")
}

pub fn safe_join_inside_root(root: &Path, rel: &Path) -> Result<PathBuf, BeamshareError> {
    let mut current = root.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            return Err(BeamshareError::InvalidPath("non-normal path component".into()));
        };
        current.push(seg);
        if let Ok(meta) = std::fs::symlink_metadata(&current) {
            if meta.file_type().is_symlink() {
                return Err(BeamshareError::InvalidPath("symlink traversal rejected".into()));
            }
        }
    }
    Ok(current)
}

pub fn resolve_collision_path(target: &Path) -> PathBuf {
    if !target.exists() {
        return target.to_path_buf();
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let stem = target.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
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
    parent.join(format!("{}-{}", stem, Uuid::new_v4()))
}
