use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use android_server::mdns::detect_local_ipv4;
use futures_util::StreamExt;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use rand::Rng;
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use shared::{
    sanitize_upload_filename, ApiErrorBody, FileEntry, AUTH_PIN_HEADER, DEFAULT_PORT, SERVICE_TYPE,
};
use tauri::{AppHandle, Manager, State};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileServerStatus {
    pub running: bool,
    pub ip: String,
    pub port: u16,
    pub pin: String,
    pub root_path: String,
    pub service_type: String,
}

impl Default for FileServerStatus {
    fn default() -> Self {
        Self {
            running: false,
            ip: detect_local_ipv4()
                .map(|i| i.to_string())
                .unwrap_or_default(),
            port: DEFAULT_PORT,
            pin: String::new(),
            root_path: default_share_root_str(),
            service_type: SERVICE_TYPE.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplorerDevice {
    pub name: String,
    pub host: String,
    pub port: u16,
}

pub struct ExplorerState {
    pub status: Mutex<FileServerStatus>,
    pub http: reqwest::Client,
    pub discovered: Arc<Mutex<HashMap<String, ExplorerDevice>>>,
    pub _mdns: Mutex<Option<ServiceDaemon>>,
}

impl ExplorerState {
    pub fn start() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .build()
            .unwrap_or_default();

        let discovered = Arc::new(Mutex::new(HashMap::new()));
        let daemon = ServiceDaemon::new().ok();
        if let Some(ref d) = daemon {
            if let Ok(rx) = d.browse(SERVICE_TYPE) {
                let map = discovered.clone();
                thread::spawn(move || {
                    while let Ok(ev) = rx.recv() {
                        match ev {
                            ServiceEvent::ServiceResolved(info) => {
                                let fullname = info.get_fullname().to_string();
                                let port = info.get_port();
                                let name = info
                                    .get_property_val_str("device")
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| {
                                        fullname
                                            .split('.')
                                            .next()
                                            .unwrap_or("Android Phone")
                                            .to_string()
                                    });
                                let host = info
                                    .get_addresses()
                                    .iter()
                                    .find(|a| a.is_ipv4())
                                    .or_else(|| info.get_addresses().iter().next())
                                    .map(|a| a.to_string());
                                if let Some(h) = host {
                                    if let Ok(mut g) = map.lock() {
                                        g.insert(fullname, ExplorerDevice { name, host: h, port });
                                    }
                                }
                            }
                            ServiceEvent::ServiceRemoved(_, fullname) => {
                                if let Ok(mut g) = map.lock() {
                                    g.remove(&fullname);
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
        }

        Self {
            status: Mutex::new(FileServerStatus::default()),
            http,
            discovered,
            _mdns: Mutex::new(daemon),
        }
    }
}

fn default_share_root_str() -> String {
    #[cfg(target_os = "android")]
    {
        "/storage/emulated/0".to_string()
    }
    #[cfg(not(target_os = "android"))]
    {
        beamshare_core::settings::default_download_dir()
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| ".".to_string())
    }
}

fn generate_pin() -> String {
    let n: u32 = rand::rngs::OsRng.gen_range(0..1_000_000);
    format!("{n:06}")
}

fn build_base_url(host: &str, port: u16) -> String {
    let trimmed = host.trim().trim_end_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}:{port}")
    }
}

async fn parse_error(resp: reqwest::Response) -> String {
    let status = resp.status();
    if let Ok(body) = resp.json::<ApiErrorBody>().await {
        return body.message;
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return "Invalid PIN. Check the 6-digit PIN shown on the phone.".to_string();
    }
    format!("Server returned HTTP {status}")
}

#[tauri::command]
pub fn get_file_server_status(state: State<'_, ExplorerState>) -> FileServerStatus {
    let mut s = state
        .status
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    if !s.running {
        s.ip = detect_local_ipv4()
            .map(|i| i.to_string())
            .unwrap_or_default();
    }
    s
}

#[tauri::command]
pub async fn start_file_server(
    app: AppHandle,
    root_path: Option<String>,
    pin: Option<String>,
    port: Option<u16>,
    state: State<'_, ExplorerState>,
) -> Result<FileServerStatus, String> {
    let chosen_port = port.unwrap_or(DEFAULT_PORT);
    let chosen_pin = pin
        .map(|p| p.trim().to_string())
        .filter(|p| p.len() >= 4)
        .unwrap_or_else(generate_pin);

    let chosen_root = root_path
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty())
        .unwrap_or_else(default_share_root_str);

    // Ensure readable root path (and give helpful guidance on Android without All Files Access).
    if std::fs::read_dir(&chosen_root).is_err() {
        #[cfg(target_os = "android")]
        {
            // Fallback check: offer clear error instead of crashing.
            let fallback = app
                .path()
                .download_dir()
                .or_else(|_| app.path().app_local_data_dir())
                .ok()
                .map(|p| p.display().to_string());
            let hint = fallback
                .map(|f| format!(" Or tap 'Choose Folder' / enter '{f}'."))
                .unwrap_or_default();
            return Err(format!(
                "Cannot access '{chosen_root}'. Grant 'All files access' in Android Settings for Beamshare.{hint}"
            ));
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = app;
            return Err(format!("Cannot open folder '{chosen_root}'. Check the path exists."));
        }
    }

    let root_for_srv = chosen_root.clone();
    let pin_for_srv = chosen_pin.clone();
    tauri::async_runtime::spawn_blocking(move || {
        android_server::start_server(root_for_srv, pin_for_srv, chosen_port)
    })
    .await
    .map_err(|e| format!("Failed starting file server: {e}"))?
    .map_err(|e| e.to_string())?;

    let ip = detect_local_ipv4()
        .map(|i| i.to_string())
        .unwrap_or_else(|| "0.0.0.0".to_string());

    let next = FileServerStatus {
        running: true,
        ip,
        port: chosen_port,
        pin: chosen_pin,
        root_path: chosen_root,
        service_type: SERVICE_TYPE.to_string(),
    };
    if let Ok(mut g) = state.status.lock() {
        *g = next.clone();
    }
    Ok(next)
}

#[tauri::command]
pub async fn stop_file_server(state: State<'_, ExplorerState>) -> Result<FileServerStatus, String> {
    tauri::async_runtime::spawn_blocking(android_server::stop_server)
        .await
        .map_err(|e| format!("Failed stopping file server: {e}"))?;

    let mut next = state
        .status
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    next.running = false;
    next.ip = detect_local_ipv4()
        .map(|i| i.to_string())
        .unwrap_or_default();
    if let Ok(mut g) = state.status.lock() {
        *g = next.clone();
    }
    Ok(next)
}

#[tauri::command]
pub fn explorer_discover_devices(state: State<'_, ExplorerState>) -> Vec<ExplorerDevice> {
    let mut list: Vec<ExplorerDevice> = state
        .discovered
        .lock()
        .map(|g| g.values().cloned().collect())
        .unwrap_or_default();
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    list
}

#[tauri::command]
pub async fn explorer_list_files(
    host: String,
    port: u16,
    pin: String,
    path: String,
    state: State<'_, ExplorerState>,
) -> Result<Vec<FileEntry>, String> {
    let base = build_base_url(&host, port);
    let resp = state
        .http
        .get(format!("{base}/api/files"))
        .query(&[("path", path.as_str())])
        .header(AUTH_PIN_HEADER, pin.trim())
        .send()
        .await
        .map_err(|e| format!("Could not reach {base}: {e}"))?;

    if !resp.status().is_success() {
        return Err(parse_error(resp).await);
    }
    resp.json::<Vec<FileEntry>>()
        .await
        .map_err(|e| format!("Invalid response: {e}"))
}

#[tauri::command]
pub async fn explorer_get_stream_token(
    host: String,
    port: u16,
    pin: String,
    state: State<'_, ExplorerState>,
) -> Result<String, String> {
    let base = build_base_url(&host, port);
    let resp = state
        .http
        .get(format!("{base}/api/stream-token"))
        .header(AUTH_PIN_HEADER, pin.trim())
        .send()
        .await
        .map_err(|e| format!("Could not reach {base}: {e}"))?;

    if !resp.status().is_success() {
        return Err(parse_error(resp).await);
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid stream token response: {e}"))?;
    val["token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "Stream token missing from server response.".to_string())
}

#[tauri::command]
pub async fn explorer_download_file(
    app: AppHandle,
    host: String,
    port: u16,
    pin: String,
    remote_path: String,
    filename: String,
    open_after: bool,
    state: State<'_, ExplorerState>,
) -> Result<String, String> {
    let safe_name = sanitize_upload_filename(&filename)
        .map_err(|e| format!("Refused unsafe filename: {e}"))?;
    let base = build_base_url(&host, port);

    let dl_root = app
        .path()
        .download_dir()
        .or_else(|_| app.path().app_local_data_dir())
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("BeamshareExplorer");
    tokio::fs::create_dir_all(&dl_root)
        .await
        .map_err(|e| format!("Failed creating download folder: {e}"))?;
    let dest = dl_root.join(&safe_name);

    let resp = state
        .http
        .get(format!("{base}/api/download"))
        .query(&[("path", remote_path.as_str())])
        .header(AUTH_PIN_HEADER, pin.trim())
        .send()
        .await
        .map_err(|e| format!("Download failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(parse_error(resp).await);
    }

    let mut file = tokio::fs::File::create(&dest)
        .await
        .map_err(|e| format!("Failed creating file: {e}"))?;
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                drop(file);
                let _ = tokio::fs::remove_file(&dest).await;
                return Err(format!("Download interrupted: {e}"));
            }
        };
        if let Err(e) = file.write_all(&chunk).await {
            drop(file);
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(format!("Disk write error: {e}"));
        }
    }
    if let Err(e) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&dest).await;
        return Err(format!("Flush error: {e}"));
    }
    drop(file);

    #[cfg(not(target_os = "android"))]
    if open_after {
        let _ = open::that(&dest);
    }
    #[cfg(target_os = "android")]
    let _ = open_after;

    Ok(dest.display().to_string())
}

#[tauri::command]
pub async fn explorer_upload_files(
    app: AppHandle,
    host: String,
    port: u16,
    pin: String,
    remote_dir: String,
    local_paths: Vec<String>,
    state: State<'_, ExplorerState>,
) -> Result<usize, String> {
    if local_paths.is_empty() {
        return Ok(0);
    }
    let base = build_base_url(&host, port);
    let mut uploaded = 0usize;

    for raw in local_paths {
        let app_c = app.clone();
        let resolved: PathBuf = tauri::async_runtime::spawn_blocking(move || {
            crate::resolve_selected_path(&app_c, &raw)
        })
        .await
        .map_err(|e| format!("Failed preparing upload: {e}"))??;

        let name = resolved
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| "Invalid upload filename".to_string())?
            .to_string();
        let meta = tokio::fs::metadata(&resolved)
            .await
            .map_err(|e| format!("Cannot read '{name}': {e}"))?;
        if !meta.is_file() {
            continue;
        }
        let file = tokio::fs::File::open(&resolved)
            .await
            .map_err(|e| format!("Cannot open '{name}': {e}"))?;
        let stream = ReaderStream::with_capacity(file, 1024 * 1024);
        let body = reqwest::Body::wrap_stream(stream);
        let part = Part::stream_with_length(body, meta.len()).file_name(name.clone());
        let form = Form::new().part("file", part);

        let resp = state
            .http
            .post(format!("{base}/api/upload"))
            .query(&[("path", remote_dir.as_str())])
            .header(AUTH_PIN_HEADER, pin.trim())
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("Upload '{name}' failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(parse_error(resp).await);
        }
        uploaded += 1;
    }

    Ok(uploaded)
}

#[tauri::command]
pub async fn explorer_delete_entry(
    host: String,
    port: u16,
    pin: String,
    remote_path: String,
    state: State<'_, ExplorerState>,
) -> Result<(), String> {
    let base = build_base_url(&host, port);
    let resp = state
        .http
        .delete(format!("{base}/api/delete"))
        .query(&[("path", remote_path.as_str())])
        .header(AUTH_PIN_HEADER, pin.trim())
        .send()
        .await
        .map_err(|e| format!("Delete failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(parse_error(resp).await);
    }
    Ok(())
}
