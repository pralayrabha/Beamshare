use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::thread;
use std::time::{Duration, Instant};

use android_server::mdns::detect_local_ipv4;
use futures_util::StreamExt;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use rand::Rng;
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use shared::{
    sanitize_upload_filename, ApiErrorBody, FileEntry, MoveCopyRequest, AUTH_PIN_HEADER,
    DEFAULT_PORT, SERVICE_TYPE,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

const DOWNLOAD_BUF_SIZE: usize = 4 * 1024 * 1024;
const UPLOAD_CHUNK_SIZE: usize = 4 * 1024 * 1024;
const PROGRESS_INTERVAL_MS: u128 = 80;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadedFileInfo {
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileServerStatus {
    pub running: bool,
    pub ip: String,
    pub port: u16,
    pub pin: String,
    pub root_path: String,
    pub service_type: String,
    pub client_connected: bool,
    pub all_files_access: bool,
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
            client_connected: false,
            all_files_access: has_all_files_access(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplorerDevice {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub platform: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExplorerProgressEvent {
    pub transfer_id: String,
    pub kind: &'static str,
    pub file_name: String,
    pub file_index: usize,
    pub total_files: usize,
    pub bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub eta_secs: Option<u64>,
    pub done: bool,
    pub cancelled: bool,
    pub error: Option<String>,
}

pub struct ExplorerState {
    pub status: Mutex<FileServerStatus>,
    pub http: reqwest::Client,
    pub discovered: Arc<Mutex<HashMap<String, ExplorerDevice>>>,
    pub cancel_flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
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
                                            .unwrap_or("PhoneStream Device")
                                            .to_string()
                                    });
                                let platform = info
                                    .get_property_val_str("platform")
                                    .map(|s| s.to_ascii_lowercase())
                                    .unwrap_or_default();
                                let host = info
                                    .get_addresses()
                                    .iter()
                                    .find(|a| a.is_ipv4())
                                    .or_else(|| info.get_addresses().iter().next())
                                    .map(|a| a.to_string());
                                if let Some(h) = host {
                                    if let Ok(mut g) = map.lock() {
                                        g.insert(
                                            fullname,
                                            ExplorerDevice {
                                                name,
                                                host: h,
                                                port,
                                                platform,
                                            },
                                        );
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
            cancel_flags: Mutex::new(HashMap::new()),
            _mdns: Mutex::new(daemon),
        }
    }

    fn register_cancel(&self, transfer_id: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut g) = self.cancel_flags.lock() {
            g.insert(transfer_id.to_string(), flag.clone());
        }
        flag
    }

    fn clear_cancel(&self, transfer_id: &str) {
        if let Ok(mut g) = self.cancel_flags.lock() {
            g.remove(transfer_id);
        }
    }
}

#[cfg(target_os = "android")]
mod android_native {
    use std::mem::ManuallyDrop;

    use jni::objects::{JClass, JObject, JValue};
    use jni::{JNIEnv, JavaVM};

    fn with_bridge<T>(
        f: impl FnOnce(&mut JNIEnv, &JObject, &JClass) -> Result<T, String>,
    ) -> Result<T, String> {
        let android_ctx = ndk_context::android_context();
        let vm = unsafe { JavaVM::from_raw(android_ctx.vm().cast()) }
            .map_err(|e| format!("Failed getting JavaVM: {e}"))?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| format!("Failed attaching JVM thread: {e}"))?;
        let ctx_obj = ManuallyDrop::new(unsafe { JObject::from_raw(android_ctx.context().cast()) });

        let loader = env
            .call_method(&*ctx_obj, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])
            .map_err(|e| {
                let _ = env.exception_clear();
                format!("getClassLoader failed: {e}")
            })?
            .l()
            .map_err(|e| format!("ClassLoader error: {e}"))?;

        let cls_name = env
            .new_string("app.beamshare.BeamshareNative")
            .map_err(|e| format!("String alloc failed: {e}"))?;
        let cls_obj = env
            .call_method(
                &loader,
                "loadClass",
                "(Ljava/lang/String;)Ljava/lang/Class;",
                &[JValue::Object(&cls_name)],
            )
            .map_err(|e| {
                let _ = env.exception_clear();
                format!("loadClass BeamshareNative failed: {e}")
            })?
            .l()
            .map_err(|e| format!("Class object error: {e}"))?;
        let cls = JClass::from(cls_obj);

        let res = f(&mut env, &ctx_obj, &cls);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        res
    }

    pub fn has_all_files_access() -> bool {
        with_bridge(|env, _ctx, cls| {
            env.call_static_method(cls, "hasAllFilesAccess", "()Z", &[])
                .map_err(|e| format!("hasAllFilesAccess failed: {e}"))?
                .z()
                .map_err(|e| format!("boolean decode failed: {e}"))
        })
        .unwrap_or(true)
    }

    pub fn open_all_files_access() -> Result<(), String> {
        with_bridge(|env, ctx, cls| {
            env.call_static_method(
                cls,
                "openAllFilesAccess",
                "(Landroid/content/Context;)V",
                &[JValue::Object(ctx)],
            )
            .map_err(|e| format!("openAllFilesAccess failed: {e}"))?;
            Ok(())
        })
    }

    pub fn open_local_file(path: &str, mime: &str) -> Result<(), String> {
        with_bridge(|env, ctx, cls| {
            let j_path = env.new_string(path).map_err(|e| e.to_string())?;
            let j_mime = env.new_string(mime).map_err(|e| e.to_string())?;
            env.call_static_method(
                cls,
                "openLocalFile",
                "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)V",
                &[
                    JValue::Object(ctx),
                    JValue::Object(&j_path),
                    JValue::Object(&j_mime),
                ],
            )
            .map_err(|e| {
                let _ = env.exception_clear();
                format!("No compatible app found to open this file: {e}")
            })?;
            Ok(())
        })
    }

    pub fn open_url(url: &str) -> Result<(), String> {
        with_bridge(|env, ctx, cls| {
            let j_url = env.new_string(url).map_err(|e| e.to_string())?;
            env.call_static_method(
                cls,
                "openUrl",
                "(Landroid/content/Context;Ljava/lang/String;)V",
                &[JValue::Object(ctx), JValue::Object(&j_url)],
            )
            .map_err(|e| {
                let _ = env.exception_clear();
                format!("Could not open URL: {e}")
            })?;
            Ok(())
        })
    }

    pub fn open_stream_url(url: &str, mime: &str) -> Result<(), String> {
        with_bridge(|env, ctx, cls| {
            let j_url = env.new_string(url).map_err(|e| e.to_string())?;
            let j_mime = env.new_string(mime).map_err(|e| e.to_string())?;
            env.call_static_method(
                cls,
                "openStreamUrl",
                "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)V",
                &[
                    JValue::Object(ctx),
                    JValue::Object(&j_url),
                    JValue::Object(&j_mime),
                ],
            )
            .map_err(|e| {
                let _ = env.exception_clear();
                format!("Could not open stream URL: {e}")
            })?;
            Ok(())
        })
    }

    pub fn stage_content_uri(uri: &str, dest_dir: &str) -> Result<String, String> {
        with_bridge(|env, ctx, cls| {
            let j_uri = env.new_string(uri).map_err(|e| e.to_string())?;
            let j_dir = env.new_string(dest_dir).map_err(|e| e.to_string())?;
            let out = env
                .call_static_method(
                    cls,
                    "resolveOrStageContentUri",
                    "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                    &[
                        JValue::Object(ctx),
                        JValue::Object(&j_uri),
                        JValue::Object(&j_dir),
                    ],
                )
                .map_err(|e| {
                    let _ = env.exception_clear();
                    format!("ContentResolver call failed: {e}")
                })?
                .l()
                .map_err(|e| format!("ContentResolver return decode failed: {e}"))?;
            let j_str = jni::objects::JString::from(out);
            let res: String = env
                .get_string(&j_str)
                .map_err(|e| format!("Path UTF-8 decode failed: {e}"))?
                .into();
            if let Some(err) = res.strip_prefix("ERR:") {
                return Err(err.to_string());
            }
            Ok(res)
        })
    }
    pub fn inspect_content_uri(uri: &str) -> Result<super::AndroidUriInfo, String> {
        with_bridge(|env, ctx, cls| {
            let j_uri = env.new_string(uri).map_err(|e| e.to_string())?;
            let out = env
                .call_static_method(
                    cls,
                    "inspectContentUri",
                    "(Landroid/content/Context;Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(ctx), JValue::Object(&j_uri)],
                )
                .map_err(|e| {
                    let _ = env.exception_clear();
                    format!("inspectContentUri failed: {e}")
                })?
                .l()
                .map_err(|e| format!("inspectContentUri return decode failed: {e}"))?;
            let j_str = jni::objects::JString::from(out);
            let res: String = env
                .get_string(&j_str)
                .map_err(|e| format!("Metadata UTF-8 decode failed: {e}"))?
                .into();
            if let Some(err) = res.strip_prefix("ERR:") {
                return Err(err.to_string());
            }
            if let Some(path) = res.strip_prefix("PATH:") {
                return Ok(super::AndroidUriInfo::DirectPath(std::path::PathBuf::from(path)));
            }
            if let Some(payload) = res.strip_prefix("URI:") {
                let mut parts = payload.splitn(3, '\n');
                let name = parts.next().unwrap_or("shared_file").to_string();
                let size = parts
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                let mime = parts.next().unwrap_or("").to_string();
                return Ok(super::AndroidUriInfo::ContentUri { name, size, mime });
            }
            Err(format!("Unexpected metadata response: {res}"))
        })
    }

    pub fn open_content_uri_fd(uri: &str) -> Result<std::fs::File, String> {
        use std::os::unix::io::FromRawFd;
        with_bridge(|env, ctx, cls| {
            let j_uri = env.new_string(uri).map_err(|e| e.to_string())?;
            let fd = env
                .call_static_method(
                    cls,
                    "openContentUriFd",
                    "(Landroid/content/Context;Ljava/lang/String;)I",
                    &[JValue::Object(ctx), JValue::Object(&j_uri)],
                )
                .map_err(|e| {
                    let _ = env.exception_clear();
                    format!("openContentUriFd failed: {e}")
                })?
                .i()
                .map_err(|e| format!("openContentUriFd return decode failed: {e}"))?;
            if fd < 0 {
                return Err("ContentResolver could not open file descriptor".to_string());
            }
            // SAFETY: BeamshareNative.openContentUriFd calls ParcelFileDescriptor.detachFd(),
            // transferring sole ownership of this valid descriptor to std::fs::File.
            Ok(unsafe { std::fs::File::from_raw_fd(fd) })
        })
    }
}

#[cfg(target_os = "android")]
pub(crate) enum AndroidUriInfo {
    DirectPath(PathBuf),
    ContentUri { name: String, size: u64, mime: String },
}

#[cfg(target_os = "android")]
pub(crate) fn android_stage_content_uri(uri: &str, dest_dir: &PathBuf) -> Result<PathBuf, String> {
    let dir_str = dest_dir.display().to_string();
    let out = android_native::stage_content_uri(uri, &dir_str)?;
    Ok(PathBuf::from(out))
}

#[cfg(target_os = "android")]
pub(crate) fn android_inspect_content_uri(uri: &str) -> Result<AndroidUriInfo, String> {
    android_native::inspect_content_uri(uri)
}

#[cfg(target_os = "android")]
pub(crate) fn android_open_content_uri_fd(uri: &str) -> Result<std::fs::File, String> {
    android_native::open_content_uri_fd(uri)
}

fn has_all_files_access() -> bool {
    #[cfg(target_os = "android")]
    {
        android_native::has_all_files_access()
    }
    #[cfg(not(target_os = "android"))]
    {
        true
    }
}

fn open_local_file(path: &PathBuf, mime: &str) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        android_native::open_local_file(&path.display().to_string(), mime)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = mime;
        open::that(path).map_err(|e| format!("Could not launch default app: {e}"))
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
        return "Invalid PIN. Check the 6-digit PIN shown on the other device.".to_string();
    }
    format!("Server returned HTTP {status}")
}

fn compute_speed_eta(bytes: u64, total: u64, started: Instant) -> (f64, Option<u64>) {
    let elapsed = started.elapsed().as_secs_f64();
    if elapsed < 0.05 || bytes == 0 {
        return (0.0, None);
    }
    let speed = bytes as f64 / elapsed;
    let eta = if total > bytes && speed > 1.0 {
        Some(((total - bytes) as f64 / speed).ceil() as u64)
    } else {
        Some(0)
    };
    (speed, eta)
}

fn emit_progress(app: &AppHandle, ev: ExplorerProgressEvent) {
    let _ = app.emit("explorer://transfer-progress", ev);
}

struct ProgressStream {
    inner: ReaderStream<tokio::fs::File>,
    sent: u64,
    total: u64,
    cancel: Arc<AtomicBool>,
    started: Instant,
    last_emit: Instant,
    app: AppHandle,
    transfer_id: String,
    file_name: String,
    file_index: usize,
    total_files: usize,
}

impl futures_util::Stream for ProgressStream {
    type Item = <ReaderStream<tokio::fs::File> as futures_util::Stream>::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.cancel.load(Ordering::Relaxed) {
            return Poll::Ready(Some(Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "Upload cancelled",
            ))));
        }

        let res = Pin::new(&mut self.inner).poll_next(cx);
        if let Poll::Ready(Some(Ok(ref chunk))) = res {
            self.sent = self.sent.saturating_add(chunk.len() as u64);
            if self.last_emit.elapsed().as_millis() >= PROGRESS_INTERVAL_MS || self.sent >= self.total
            {
                let (speed_bps, eta_secs) = compute_speed_eta(self.sent, self.total, self.started);
                self.last_emit = Instant::now();
                emit_progress(
                    &self.app,
                    ExplorerProgressEvent {
                        transfer_id: self.transfer_id.clone(),
                        kind: "upload",
                        file_name: self.file_name.clone(),
                        file_index: self.file_index,
                        total_files: self.total_files,
                        bytes: self.sent,
                        total_bytes: self.total,
                        speed_bps,
                        eta_secs,
                        done: false,
                        cancelled: false,
                        error: None,
                    },
                );
            }
        }
        res
    }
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
        s.client_connected = false;
    } else {
        s.client_connected = android_server::is_client_connected();
    }
    s.all_files_access = has_all_files_access();
    s
}

#[tauri::command]
pub fn explorer_open_all_files_access() -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        android_native::open_all_files_access()
    }
    #[cfg(not(target_os = "android"))]
    {
        Ok(())
    }
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("Only http/https URLs are allowed.".to_string());
    }
    #[cfg(target_os = "android")]
    {
        android_native::open_url(trimmed)
    }
    #[cfg(not(target_os = "android"))]
    {
        open::that(trimmed).map_err(|e| format!("Failed opening link: {e}"))
    }
}

#[tauri::command]
pub fn open_stream_url(url: String, mime: Option<String>) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("Only http/https URLs are allowed.".to_string());
    }
    #[cfg(target_os = "android")]
    {
        let m = mime.as_deref().unwrap_or("*/*");
        android_native::open_stream_url(trimmed, m)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = mime;
        open::that(trimmed).map_err(|e| format!("Failed opening stream: {e}"))
    }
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

    if std::fs::read_dir(&chosen_root).is_err() {
        #[cfg(target_os = "android")]
        {
            let fallback = app
                .path()
                .download_dir()
                .or_else(|_| app.path().app_local_data_dir())
                .ok()
                .map(|p| p.display().to_string());
            let hint = fallback
                .map(|f| format!(" Or enter '{f}'."))
                .unwrap_or_default();
            return Err(format!(
                "Cannot access '{chosen_root}'. Tap 'Grant All Files Access' to allow Beamshare to browse files.{hint}"
            ));
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = app;
            return Err(format!(
                "Cannot open folder '{chosen_root}'. Check the path exists."
            ));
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
        client_connected: false,
        all_files_access: has_all_files_access(),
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
    next.client_connected = false;
    next.all_files_access = has_all_files_access();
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
pub async fn explorer_disconnect(
    host: String,
    port: u16,
    pin: String,
    state: State<'_, ExplorerState>,
) -> Result<(), String> {
    let base = build_base_url(&host, port);
    let _ = state
        .http
        .post(format!("{base}/api/disconnect"))
        .header(AUTH_PIN_HEADER, pin.trim())
        .send()
        .await;
    Ok(())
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
pub fn explorer_cancel_transfer(transfer_id: String, state: State<'_, ExplorerState>) -> bool {
    if let Ok(g) = state.cancel_flags.lock() {
        if let Some(flag) = g.get(&transfer_id) {
            flag.store(true, Ordering::Relaxed);
            return true;
        }
    }
    false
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
    transfer_id: Option<String>,
    dest_mode: Option<String>,
    state: State<'_, ExplorerState>,
) -> Result<String, String> {
    let tid = transfer_id.unwrap_or_else(|| Uuid::new_v4().to_string());
    let cancel = state.register_cancel(&tid);

    let result = async {
        let safe_name = sanitize_upload_filename(&filename)
            .map_err(|e| format!("Refused unsafe filename: {e}"))?;
        let base = build_base_url(&host, port);

        let is_stream = dest_mode.as_deref() == Some("stream");
        let root_dir = if is_stream {
            app.path()
                .app_cache_dir()
                .or_else(|_| app.path().app_local_data_dir())
                .unwrap_or_else(|_| std::env::temp_dir())
                .join("BeamshareStream")
        } else {
            app.path()
                .download_dir()
                .or_else(|_| app.path().app_local_data_dir())
                .unwrap_or_else(|_| std::env::temp_dir())
                .join("BeamshareExplorer")
        };
        tokio::fs::create_dir_all(&root_dir)
            .await
            .map_err(|e| format!("Failed creating folder: {e}"))?;
        let dest = root_dir.join(&safe_name);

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

        let total_bytes = resp.content_length().unwrap_or(0);
        let raw_file = tokio::fs::File::create(&dest)
            .await
            .map_err(|e| format!("Failed creating file: {e}"))?;
        let mut writer = BufWriter::with_capacity(DOWNLOAD_BUF_SIZE, raw_file);
        let mut stream = resp.bytes_stream();
        let started = Instant::now();
        let mut last_emit = Instant::now();
        let mut received = 0u64;

        emit_progress(
            &app,
            ExplorerProgressEvent {
                transfer_id: tid.clone(),
                kind: "download",
                file_name: safe_name.clone(),
                file_index: 1,
                total_files: 1,
                bytes: 0,
                total_bytes,
                speed_bps: 0.0,
                eta_secs: None,
                done: false,
                cancelled: false,
                error: None,
            },
        );

        while let Some(chunk_res) = stream.next().await {
            if cancel.load(Ordering::Relaxed) {
                drop(writer);
                let _ = tokio::fs::remove_file(&dest).await;
                emit_progress(
                    &app,
                    ExplorerProgressEvent {
                        transfer_id: tid.clone(),
                        kind: "download",
                        file_name: safe_name.clone(),
                        file_index: 1,
                        total_files: 1,
                        bytes: received,
                        total_bytes,
                        speed_bps: 0.0,
                        eta_secs: None,
                        done: true,
                        cancelled: true,
                        error: Some("Cancelled".to_string()),
                    },
                );
                return Err("Download cancelled".to_string());
            }

            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    drop(writer);
                    let _ = tokio::fs::remove_file(&dest).await;
                    return Err(format!("Download interrupted: {e}"));
                }
            };
            if let Err(e) = writer.write_all(&chunk).await {
                drop(writer);
                let _ = tokio::fs::remove_file(&dest).await;
                return Err(format!("Disk write error: {e}"));
            }
            received = received.saturating_add(chunk.len() as u64);

            if last_emit.elapsed().as_millis() >= PROGRESS_INTERVAL_MS {
                let (speed_bps, eta_secs) = compute_speed_eta(received, total_bytes, started);
                last_emit = Instant::now();
                emit_progress(
                    &app,
                    ExplorerProgressEvent {
                        transfer_id: tid.clone(),
                        kind: "download",
                        file_name: safe_name.clone(),
                        file_index: 1,
                        total_files: 1,
                        bytes: received,
                        total_bytes,
                        speed_bps,
                        eta_secs,
                        done: false,
                        cancelled: false,
                        error: None,
                    },
                );
            }
        }

        if let Err(e) = writer.flush().await {
            drop(writer);
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(format!("Flush error: {e}"));
        }
        drop(writer);

        let (speed_bps, _) = compute_speed_eta(received, received, started);
        emit_progress(
            &app,
            ExplorerProgressEvent {
                transfer_id: tid.clone(),
                kind: "download",
                file_name: safe_name.clone(),
                file_index: 1,
                total_files: 1,
                bytes: received,
                total_bytes: received.max(total_bytes),
                speed_bps,
                eta_secs: Some(0),
                done: true,
                cancelled: false,
                error: None,
            },
        );

        if open_after {
            let mime = mime_guess::from_path(&dest)
                .first_or_octet_stream()
                .essence_str()
                .to_string();
            let dest_clone = dest.clone();
            std::thread::spawn(move || {
                let _ = open_local_file(&dest_clone, &mime);
            });
        }

        Ok(dest.display().to_string())
    }
    .await;

    state.clear_cancel(&tid);
    if let Err(ref e) = result {
        if e != "Download cancelled" {
            emit_progress(
                &app,
                ExplorerProgressEvent {
                    transfer_id: tid,
                    kind: "download",
                    file_name: filename,
                    file_index: 1,
                    total_files: 1,
                    bytes: 0,
                    total_bytes: 0,
                    speed_bps: 0.0,
                    eta_secs: None,
                    done: true,
                    cancelled: false,
                    error: Some(e.clone()),
                },
            );
        }
    }
    result
}

#[tauri::command]
pub async fn explorer_upload_files(
    app: AppHandle,
    host: String,
    port: u16,
    pin: String,
    remote_dir: String,
    local_paths: Vec<String>,
    transfer_id: Option<String>,
    state: State<'_, ExplorerState>,
) -> Result<Vec<UploadedFileInfo>, String> {
    if local_paths.is_empty() {
        return Ok(Vec::new());
    }
    let tid = transfer_id.unwrap_or_else(|| Uuid::new_v4().to_string());
    let cancel = state.register_cancel(&tid);
    let total_files = local_paths.len();

    let result = async {
        let base = build_base_url(&host, port);
        let mut uploaded: Vec<UploadedFileInfo> = Vec::with_capacity(total_files);

        for (idx, raw) in local_paths.into_iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                emit_progress(
                    &app,
                    ExplorerProgressEvent {
                        transfer_id: tid.clone(),
                        kind: "upload",
                        file_name: String::new(),
                        file_index: idx + 1,
                        total_files,
                        bytes: 0,
                        total_bytes: 0,
                        speed_bps: 0.0,
                        eta_secs: None,
                        done: true,
                        cancelled: true,
                        error: Some("Cancelled".to_string()),
                    },
                );
                return Err("Upload cancelled".to_string());
            }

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
            let total_bytes = meta.len();
            let file = tokio::fs::File::open(&resolved)
                .await
                .map_err(|e| format!("Cannot open '{name}': {e}"))?;

            let reader = ReaderStream::with_capacity(file, UPLOAD_CHUNK_SIZE);
            let started = Instant::now();
            emit_progress(
                &app,
                ExplorerProgressEvent {
                    transfer_id: tid.clone(),
                    kind: "upload",
                    file_name: name.clone(),
                    file_index: idx + 1,
                    total_files,
                    bytes: 0,
                    total_bytes,
                    speed_bps: 0.0,
                    eta_secs: None,
                    done: false,
                    cancelled: false,
                    error: None,
                },
            );

            let prog_stream = ProgressStream {
                inner: reader,
                sent: 0,
                total: total_bytes,
                cancel: cancel.clone(),
                started,
                last_emit: started,
                app: app.clone(),
                transfer_id: tid.clone(),
                file_name: name.clone(),
                file_index: idx + 1,
                total_files,
            };

            let body = reqwest::Body::wrap_stream(prog_stream);
            let part = Part::stream_with_length(body, total_bytes).file_name(name.clone());
            let form = Form::new().part("file", part);

            let resp = state
                .http
                .post(format!("{base}/api/upload"))
                .query(&[("path", remote_dir.as_str())])
                .header(AUTH_PIN_HEADER, pin.trim())
                .multipart(form)
                .send()
                .await
                .map_err(|e| {
                    if cancel.load(Ordering::Relaxed) {
                        "Upload cancelled".to_string()
                    } else {
                        format!("Upload '{name}' failed: {e}")
                    }
                })?;

            if !resp.status().is_success() {
                return Err(parse_error(resp).await);
            }
            uploaded.push(UploadedFileInfo {
                name: name.clone(),
                size: total_bytes,
            });

            let (speed_bps, _) = compute_speed_eta(total_bytes, total_bytes, started);
            emit_progress(
                &app,
                ExplorerProgressEvent {
                    transfer_id: tid.clone(),
                    kind: "upload",
                    file_name: name,
                    file_index: idx + 1,
                    total_files,
                    bytes: total_bytes,
                    total_bytes,
                    speed_bps,
                    eta_secs: Some(0),
                    done: idx + 1 == total_files,
                    cancelled: false,
                    error: None,
                },
            );
        }

        Ok(uploaded)
    }
    .await;

    state.clear_cancel(&tid);
    if let Err(ref e) = result {
        let is_cancel = e == "Upload cancelled";
        emit_progress(
            &app,
            ExplorerProgressEvent {
                transfer_id: tid,
                kind: "upload",
                file_name: String::new(),
                file_index: 1,
                total_files,
                bytes: 0,
                total_bytes: 0,
                speed_bps: 0.0,
                eta_secs: None,
                done: true,
                cancelled: is_cancel,
                error: Some(e.clone()),
            },
        );
    }
    result
}

#[tauri::command]
pub async fn explorer_move_entry(
    host: String,
    port: u16,
    pin: String,
    src: String,
    dest_dir: String,
    state: State<'_, ExplorerState>,
) -> Result<FileEntry, String> {
    let base = build_base_url(&host, port);
    let resp = state
        .http
        .post(format!("{base}/api/move"))
        .header(AUTH_PIN_HEADER, pin.trim())
        .json(&MoveCopyRequest { src, dest_dir })
        .send()
        .await
        .map_err(|e| format!("Move failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(parse_error(resp).await);
    }
    resp.json::<FileEntry>()
        .await
        .map_err(|e| format!("Invalid move response: {e}"))
}

#[tauri::command]
pub async fn explorer_copy_entry(
    host: String,
    port: u16,
    pin: String,
    src: String,
    dest_dir: String,
    state: State<'_, ExplorerState>,
) -> Result<FileEntry, String> {
    let base = build_base_url(&host, port);
    let resp = state
        .http
        .post(format!("{base}/api/copy"))
        .header(AUTH_PIN_HEADER, pin.trim())
        .json(&MoveCopyRequest { src, dest_dir })
        .send()
        .await
        .map_err(|e| format!("Copy failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(parse_error(resp).await);
    }
    resp.json::<FileEntry>()
        .await
        .map_err(|e| format!("Invalid copy response: {e}"))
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
