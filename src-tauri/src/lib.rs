mod explorer;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use beamshare_core::{
    AppSettings, BeamshareEngine, DiscoveredDevice, EngineStatus, IncomingRequestNotice,
    SelectedFile, SettingsPatch, TransferSnapshot,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_fs::{FilePath, FsExt, OpenOptions};
use uuid::Uuid;

pub struct AppState {
    pub engine: Arc<BeamshareEngine>,
}

const STAGING_DIR_NAME: &str = "beamshare-staged";
const STAGING_MAX_AGE: Duration = Duration::from_secs(2 * 60 * 60);
const COPY_BUF_SIZE: usize = 4 * 1024 * 1024; // 4 MiB streaming buffer

#[tauri::command]
async fn get_status(state: State<'_, AppState>) -> Result<EngineStatus, String> {
    Ok(state.engine.status().await)
}

#[tauri::command]
async fn set_visibility(enabled: bool, state: State<'_, AppState>) -> Result<bool, String> {
    state
        .engine
        .set_visibility(enabled)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_devices(state: State<'_, AppState>) -> Result<Vec<DiscoveredDevice>, String> {
    Ok(state.engine.list_devices().await)
}

#[tauri::command]
async fn add_manual_device(
    ip: String,
    port: u16,
    name: Option<String>,
    state: State<'_, AppState>,
) -> Result<DiscoveredDevice, String> {
    let trimmed = ip.trim();
    if trimmed.is_empty() {
        return Err("Enter a valid device IP address.".to_string());
    }
    if port == 0 {
        return Err("Enter a valid port number (1-65535).".to_string());
    }
    Ok(state
        .engine
        .add_manual_device(trimmed.to_string(), port, name)
        .await)
}

#[tauri::command]
async fn inspect_files(
    app: AppHandle,
    paths: Vec<String>,
    state: State<'_, AppState>,
) -> Result<Vec<SelectedFile>, String> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }

    enum InspectedItem {
        LocalPath(PathBuf),
        #[allow(dead_code)]
        Ready(SelectedFile),
    }

    let items = tauri::async_runtime::spawn_blocking(move || {
        let mut out = Vec::with_capacity(paths.len());
        for raw in paths {
            #[cfg(target_os = "android")]
            {
                let trimmed = raw.trim();
                if trimmed.to_ascii_lowercase().starts_with("content://") {
                    if let Ok(info) = crate::explorer::android_inspect_content_uri(trimmed) {
                        match info {
                            crate::explorer::AndroidUriInfo::DirectPath(path) => {
                                out.push(InspectedItem::LocalPath(path));
                                continue;
                            }
                            crate::explorer::AndroidUriInfo::ContentUri { name, size, mime }
                                if size > 0 =>
                            {
                                let mime_type = if mime.is_empty() {
                                    "application/octet-stream".to_string()
                                } else {
                                    mime
                                };
                                let file_type =
                                    beamshare_core::file_picker::friendly_file_type(&name, &mime_type);
                                out.push(InspectedItem::Ready(SelectedFile {
                                    id: Uuid::new_v4().to_string(),
                                    rel_path: name.clone(),
                                    name,
                                    size,
                                    mime_type,
                                    file_type,
                                    disk_path: trimmed.to_string(),
                                }));
                                continue;
                            }
                            _ => {}
                        }
                    }
                }
            }
            out.push(InspectedItem::LocalPath(resolve_selected_path(&app, &raw)?));
        }
        Ok::<Vec<InspectedItem>, String>(out)
    })
    .await
    .map_err(|e| format!("Failed to prepare selected files: {e}"))??;

    let mut local_paths = Vec::new();
    let mut ready = Vec::new();
    for item in items {
        match item {
            InspectedItem::LocalPath(p) => local_paths.push(p),
            InspectedItem::Ready(f) => ready.push(f),
        }
    }

    if !local_paths.is_empty() {
        let mut inspected = state
            .engine
            .inspect_files(&local_paths)
            .map_err(|e| e.to_string())?;
        ready.append(&mut inspected);
    }

    if ready.is_empty() {
        return Err("No readable files selected".to_string());
    }
    Ok(ready)
}

#[tauri::command]
async fn send_files(
    target_ip: String,
    target_port: u16,
    target_name: String,
    expected_fingerprint: Option<String>,
    files: Vec<SelectedFile>,
    state: State<'_, AppState>,
) -> Result<String, String> {
    if files.is_empty() {
        return Err("Select at least one file before connecting.".to_string());
    }
    let transfer_id = Uuid::new_v4().to_string();
    let engine = state.engine.clone();
    let tid = transfer_id.clone();

    tauri::async_runtime::spawn(async move {
        let _ = engine
            .connections
            .send_files(
                tid,
                target_ip,
                target_port,
                target_name,
                expected_fingerprint,
                files,
            )
            .await;
    });

    Ok(transfer_id)
}

#[tauri::command]
async fn respond_to_request(
    request_id: String,
    accept: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state
        .engine
        .respond_to_request(&request_id, accept)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn cancel_transfer(
    transfer_id: String,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    Ok(state.engine.cancel_transfer(&transfer_id).await)
}

#[tauri::command]
async fn list_transfers(state: State<'_, AppState>) -> Result<Vec<TransferSnapshot>, String> {
    Ok(state.engine.list_transfers().await)
}

#[tauri::command]
async fn list_pending_requests(
    state: State<'_, AppState>,
) -> Result<Vec<IncomingRequestNotice>, String> {
    Ok(state.engine.list_pending_requests().await)
}

#[tauri::command]
async fn update_settings(
    patch: SettingsPatch,
    state: State<'_, AppState>,
) -> Result<AppSettings, String> {
    state
        .engine
        .update_settings(patch)
        .await
        .map_err(|e| e.to_string())
}

fn is_uri_scheme(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.starts_with("content://") || lower.starts_with("file://")
}

/// Resolve regular OS paths directly (zero-copy) and stage Android `content://` or non-path `file://` URIs.
pub(crate) fn resolve_selected_path(app: &AppHandle, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty file path returned by picker.".to_string());
    }
    if !is_uri_scheme(trimmed) {
        return Ok(PathBuf::from(trimmed));
    }

    let fp = FilePath::from_str(trimmed)
        .map_err(|e| format!("Invalid file URI returned by picker: {e}"))?;

    // Zero-copy shortcut for standard file:// URLs that map directly to a filesystem path.
    if trimmed.to_ascii_lowercase().starts_with("file://") {
        if let Ok(path) = fp.clone().into_path() {
            if path.exists() {
                return Ok(path);
            }
        }
    }

    let staging_root = staging_dir(app);
    let item_dir = staging_root.join(Uuid::new_v4().to_string());

    #[cfg(target_os = "android")]
    let android_err = {
        match crate::explorer::android_stage_content_uri(trimmed, &item_dir) {
            Ok(resolved) => {
                if !resolved.starts_with(&item_dir) {
                    let _ = std::fs::remove_dir(&item_dir);
                }
                return Ok(resolved);
            }
            Err(e) => Some(e),
        }
    };
    #[cfg(not(target_os = "android"))]
    let android_err: Option<String> = None;

    let mut opts = OpenOptions::new();
    opts.read(true);
    let mut src = app.fs().open(fp, opts.clone()).map_err(|e| match android_err {
        Some(ref ae) => format!("Could not open selected file ({ae}; fallback: {e})"),
        None => format!("Could not open selected file: {e}"),
    })?;

    let mut header = [0u8; 32];
    let head_len = src
        .read(&mut header)
        .map_err(|e| format!("Could not read selected file: {e}"))?;

    let filename = filename_from_uri(trimmed, &header[..head_len]);
    std::fs::create_dir_all(&item_dir)
        .map_err(|e| format!("Could not prepare temporary file area: {e}"))?;
    let dest_path = item_dir.join(&filename);

    let copy_result = (|| -> Result<(), String> {
        let mut dst = std::fs::File::create(&dest_path)
            .map_err(|e| format!("Could not create temporary file: {e}"))?;
        if head_len > 0 {
            dst.write_all(&header[..head_len])
                .map_err(|e| format!("Could not write temporary file: {e}"))?;
        }
        let mut buf = vec![0u8; COPY_BUF_SIZE];
        loop {
            let n = src
                .read(&mut buf)
                .map_err(|e| format!("Could not read selected file data: {e}"))?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n])
                .map_err(|e| format!("Could not write temporary file data: {e}"))?;
        }
        dst.flush()
            .map_err(|e| format!("Could not flush temporary file: {e}"))?;
        Ok(())
    })();

    if let Err(err) = copy_result {
        let _ = std::fs::remove_dir_all(&item_dir);
        return Err(err);
    }

    Ok(dest_path)
}

fn staging_dir(app: &AppHandle) -> PathBuf {
    app.path()
        .app_cache_dir()
        .or_else(|_| app.path().app_local_data_dir())
        .unwrap_or_else(|_| std::env::temp_dir())
        .join(STAGING_DIR_NAME)
}

fn prune_stale_staged_files(app: &AppHandle) {
    let root = staging_dir(app);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified = meta.modified().unwrap_or(now);
        if now.duration_since(modified).unwrap_or_default() > STAGING_MAX_AGE {
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn detect_extension_from_magic(buf: &[u8]) -> Option<&'static str> {
    if buf.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpg");
    }
    if buf.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("png");
    }
    if buf.starts_with(b"GIF87a") || buf.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if buf.len() >= 12 && &buf[0..4] == b"RIFF" && &buf[8..12] == b"WEBP" {
        return Some("webp");
    }
    if buf.len() >= 12 && &buf[0..4] == b"RIFF" && &buf[8..12] == b"WAVE" {
        return Some("wav");
    }
    if buf.len() >= 12 && &buf[4..8] == b"ftyp" {
        let brand = &buf[8..12];
        if brand == b"qt  " {
            return Some("mov");
        }
        return Some("mp4");
    }
    if buf.starts_with(b"%PDF") {
        return Some("pdf");
    }
    if buf.starts_with(&[0x50, 0x4B, 0x03, 0x04]) {
        return Some("zip");
    }
    if buf.starts_with(&[0x1F, 0x8B]) {
        return Some("gz");
    }
    if buf.starts_with(b"ID3") || (buf.len() >= 2 && buf[0] == 0xFF && (buf[1] & 0xE0) == 0xE0) {
        return Some("mp3");
    }
    if buf.starts_with(b"OggS") {
        return Some("ogg");
    }
    if buf.starts_with(b"fLaC") {
        return Some("flac");
    }
    if buf.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some("webm");
    }
    if buf.starts_with(b"BM") {
        return Some("bmp");
    }
    None
}

fn filename_from_uri(raw: &str, magic: &[u8]) -> String {
    let decoded = percent_decode(raw);
    let no_query = decoded.split(['?', '#']).next().unwrap_or(&decoded);
    let last_seg = no_query
        .rsplit(['/', '\\', ':'])
        .find(|s| !s.trim().is_empty())
        .unwrap_or("shared_file");

    let mut clean: String = last_seg
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    clean = clean.trim().trim_end_matches(['.', ' ']).to_string();

    if clean.is_empty() || clean == "." || clean == ".." {
        clean = format!("file_{}", &Uuid::new_v4().simple().to_string()[..8]);
    }

    let has_ext = Path::new(&clean)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| !e.is_empty() && e.len() <= 8)
        .unwrap_or(false);

    if !has_ext {
        if let Some(ext) = detect_extension_from_magic(magic) {
            if clean.chars().all(|c| c.is_ascii_digit()) {
                clean = format!("file_{clean}.{ext}");
            } else {
                clean = format!("{clean}.{ext}");
            }
        }
    }

    // Truncate overly long names while keeping extension intact.
    if clean.len() > 140 {
        let ext = Path::new(&clean)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let keep = 135usize.saturating_sub(ext.len());
        clean = format!("{}{}", clean.chars().take(keep).collect::<String>(), ext);
    }

    clean
}

fn ensure_writable_initial_settings(app: &AppHandle, config_dir: &Path) {
    let settings_path = config_dir.join("settings.json");
    if settings_path.exists() {
        return;
    }
    let candidate_download = app
        .path()
        .download_dir()
        .or_else(|_| app.path().app_local_data_dir())
        .or_else(|_| app.path().app_data_dir())
        .ok()
        .map(|d| d.join("Beamshare"));

    if let Some(dl_dir) = candidate_download {
        let _ = std::fs::create_dir_all(config_dir);
        let initial = AppSettings {
            download_dir: dl_dir,
            ..Default::default()
        };
        if let Ok(json) = serde_json::to_string_pretty(&initial) {
            let _ = std::fs::write(&settings_path, json);
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let handle = app.handle().clone();
            prune_stale_staged_files(&handle);

            let config_dir = app
                .path()
                .app_config_dir()
                .ok()
                .or_else(|| app.path().app_data_dir().ok());

            if let Some(ref cfg) = config_dir {
                ensure_writable_initial_settings(&handle, cfg);
            }

            let engine = tauri::async_runtime::block_on(BeamshareEngine::start(config_dir))
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            #[cfg(target_os = "android")]
            {
                let opener_handle = handle.clone();
                engine.connections.set_file_opener(Arc::new(move |path| {
                    let raw = path.to_string_lossy();
                    if raw.to_ascii_lowercase().starts_with("content://") {
                        match crate::explorer::android_open_content_uri_fd(&raw) {
                            Ok(file) => return Ok(file),
                            Err(fd_err) => {
                                let staged = resolve_selected_path(&opener_handle, &raw).map_err(
                                    |e| {
                                        beamshare_core::BeamshareError::Io(format!(
                                            "{fd_err}; fallback: {e}"
                                        ))
                                    },
                                )?;
                                return std::fs::File::open(&staged).map_err(|e| {
                                    beamshare_core::BeamshareError::Io(format!(
                                        "open {:?}: {}",
                                        staged, e
                                    ))
                                });
                            }
                        }
                    }
                    std::fs::File::open(path).map_err(|e| {
                        beamshare_core::BeamshareError::Io(format!("open {:?}: {}", path, e))
                    })
                }));
            }

            let mut rx = engine.subscribe();
            let emit_handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(ev) => {
                            let _ = emit_handle.emit("beamshare://event", ev);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            app.manage(AppState { engine });
            app.manage(explorer::ExplorerState::start());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            set_visibility,
            list_devices,
            add_manual_device,
            inspect_files,
            send_files,
            respond_to_request,
            cancel_transfer,
            list_transfers,
            list_pending_requests,
            update_settings,
            explorer::get_file_server_status,
            explorer::start_file_server,
            explorer::stop_file_server,
            explorer::explorer_open_all_files_access,
            explorer::open_external_url,
            explorer::open_stream_url,
            explorer::explorer_discover_devices,
            explorer::explorer_list_files,
            explorer::explorer_disconnect,
            explorer::explorer_get_stream_token,
            explorer::explorer_cancel_transfer,
            explorer::explorer_download_file,
            explorer::explorer_upload_files,
            explorer::explorer_move_entry,
            explorer::explorer_copy_entry,
            explorer::explorer_delete_entry,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Beamshare");
}
