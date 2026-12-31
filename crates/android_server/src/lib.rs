pub mod ftp;
pub mod mdns;
pub mod path_guard;
pub mod server;
pub mod webdav;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use mdns_sd::ServiceDaemon;
use shared::FileExplorerError;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::{error, info};

use crate::mdns::{register_mdns, DiscoveryBeacon};
use crate::server::{build_router, ServerState};

struct RunningServer {
    shutdown: CancellationToken,
    state: ServerState,
    mdns: Option<ServiceDaemon>,
    udp_beacon: Option<DiscoveryBeacon>,
    thread: Option<JoinHandle<()>>,
}

static SERVER_HANDLE: OnceLock<Mutex<Option<RunningServer>>> = OnceLock::new();

fn server_slot() -> &'static Mutex<Option<RunningServer>> {
    SERVER_HANDLE.get_or_init(|| Mutex::new(None))
}

struct TunedListener(TcpListener);

impl axum::serve::Listener for TunedListener {
    type Io = tokio::net::TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.0.accept().await {
                Ok((stream, addr)) => {
                    let _ = stream.set_nodelay(true);
                    let sock = socket2::SockRef::from(&stream);
                    let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
                    let _ = sock.set_recv_buffer_size(4 * 1024 * 1024);
                    return (stream, addr);
                }
                Err(e) => {
                    error!("Accept error: {e}");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

/// Starts the Tokio multi-threaded Axum HTTP file explorer server and mDNS broadcaster.
pub fn start_server(root_path: String, pin: String, port: u16) -> Result<(), FileExplorerError> {
    let trimmed_pin = pin.trim().to_string();
    if !trimmed_pin.is_empty() && trimmed_pin.len() < 4 {
        return Err(FileExplorerError::BadRequest(
            "Authentication PIN must be empty or at least 4 characters".into(),
        ));
    }

    let canonical_root = std::fs::canonicalize(&root_path)
        .map_err(|e| FileExplorerError::InvalidPath(format!("Invalid root path '{root_path}': {e}")))?;
    if !canonical_root.is_dir() {
        return Err(FileExplorerError::InvalidPath(
            "Root path is not a directory".into(),
        ));
    }

    // Stop any previous server cleanly before binding the port again.
    stop_server();

    let bind_addr = SocketAddr::from(([0, 0, 0, 0], port));
    let shutdown = CancellationToken::new();
    let shutdown_task = shutdown.clone();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .build()
        .map_err(|e| FileExplorerError::Server(format!("Failed to build Tokio runtime: {e}")))?;

    let state = ServerState::new(canonical_root, trimmed_pin);
    let state_handle = state.clone();
    let router = build_router(state);

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u16, String>>();
    let thread = std::thread::Builder::new()
        .name("xshare-server".into())
        .spawn(move || {
            rt.block_on(async move {
                let listener = match TcpListener::bind(bind_addr).await {
                    Ok(l) => l,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("Bind {bind_addr} failed: {e}")));
                        return;
                    }
                };
                let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
                info!("X-Share server listening on 0.0.0.0:{bound_port}");
                let _ = ready_tx.send(Ok(bound_port));

                let serve_res = axum::serve(TunedListener(listener), router)
                    .with_graceful_shutdown(async move {
                        shutdown_task.cancelled().await;
                    })
                    .await;
                if let Err(e) = serve_res {
                    error!("Axum server stopped with error: {e}");
                }
            });
        })
        .map_err(|e| FileExplorerError::Server(format!("Failed to spawn server thread: {e}")))?;

    let bound_port = match ready_rx.recv() {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => {
            let _ = thread.join();
            return Err(FileExplorerError::Io(e));
        }
        Err(_) => {
            let _ = thread.join();
            return Err(FileExplorerError::Server("Server thread exited before binding".into()));
        }
    };

    let device_name = detect_device_name();
    let mdns = register_mdns(&device_name, bound_port);
    let udp_beacon = DiscoveryBeacon::start(&device_name, bound_port);

    if let Ok(mut guard) = server_slot().lock() {
        *guard = Some(RunningServer {
            shutdown,
            state: state_handle,
            mdns,
            udp_beacon,
            thread: Some(thread),
        });
    }
    Ok(())
}

/// Returns whether a PIN-authenticated client is currently connected to the server.
pub fn is_client_connected() -> bool {
    server_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.state.is_client_connected()))
        .unwrap_or(false)
}

/// Returns the active 6-digit pairing PIN (changes automatically after every connection).
pub fn current_pin() -> String {
    server_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.state.current_pin()))
        .unwrap_or_default()
}

/// Drains host-side history events recorded while serving connected clients.
pub fn drain_history_events() -> Vec<shared::ServerHistoryEvent> {
    server_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.state.drain_history()))
        .unwrap_or_default()
}

/// Drains host-side history events encoded as a JSON array string.
pub fn drain_history_json() -> String {
    let items = drain_history_events();
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string())
}

/// Gracefully stops the running Tokio/Axum server and unregisters mDNS advertisement.
pub fn stop_server() {
    let taken = server_slot().lock().ok().and_then(|mut g| g.take());
    if let Some(mut srv) = taken {
        srv.shutdown.cancel();
        if let Some(beacon) = srv.udp_beacon.take() {
            beacon.stop();
        }
        if let Some(daemon) = srv.mdns.take() {
            let _ = daemon.shutdown();
        }
        if let Some(handle) = srv.thread.take() {
            let _ = handle.join();
        }
    }
}

/// JNI export: `RustServerBridge.startServer(rootPath: String, pin: String, port: Int): Boolean`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_startServer<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    root_path: JString<'local>,
    pin: JString<'local>,
    port: jint,
) -> jboolean {
    let root: String = match env.get_string(&root_path) {
        Ok(s) => s.into(),
        Err(_) => return JNI_FALSE,
    };
    let pin_str: String = match env.get_string(&pin) {
        Ok(s) => s.into(),
        Err(_) => return JNI_FALSE,
    };
    let port_u16 = match u16::try_from(port) {
        Ok(p) if p > 0 => p,
        _ => return JNI_FALSE,
    };

    match start_server(root, pin_str, port_u16) {
        Ok(()) => JNI_TRUE,
        Err(e) => {
            error!("JNI startServer failed: {e}");
            JNI_FALSE
        }
    }
}

/// JNI export: `RustServerBridge.isClientConnected(): Boolean`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_isClientConnected<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jboolean {
    if is_client_connected() {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// JNI export: `RustServerBridge.getCurrentPin(): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_getCurrentPin<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jni::sys::jstring {
    let pin = current_pin();
    env.new_string(pin)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `RustServerBridge.drainHistoryJson(): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_drainHistoryJson<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jni::sys::jstring {
    let json = drain_history_json();
    env.new_string(json)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `RustServerBridge.stopServer()`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_stopServer<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    stop_server();
}

/// Convenience helper for integration tests to inspect canonical root path.
pub fn canonicalize_root(path: &PathBuf) -> Result<PathBuf, FileExplorerError> {
    std::fs::canonicalize(path)
        .map_err(|e| FileExplorerError::InvalidPath(format!("Invalid root: {e}")))
}

/// Detects a friendly device name matching the host OS (never labels Windows/Linux PCs as Android).
pub fn detect_device_name() -> String {
    #[cfg(target_os = "android")]
    {
        if let Some(model) = detect_android_model() {
            return model;
        }
    }

    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(40).collect();
            }
        }
    }

    if let Ok(host) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(40).collect();
        }
    }

    for var in ["USERNAME", "USER"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(40).collect();
            }
        }
    }

    match crate::mdns::current_platform() {
        "windows" => "Windows-PC".to_string(),
        "linux" => "Linux-PC".to_string(),
        "macos" => "Mac-PC".to_string(),
        _ => "Android-Phone".to_string(),
    }
}

#[cfg(target_os = "android")]
fn detect_android_model() -> Option<String> {
    let out = std::process::Command::new("getprop")
        .arg("ro.product.model")
        .output()
        .ok()?;
    let model = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !model.is_empty() {
        return Some(model);
    }
    None
}

// ---------------------------------------------------------------------------
// PC Direct Transfer (Read-Only WebDAV + HTTP Browser Fallback) JNI Bridge
// ---------------------------------------------------------------------------

struct DirectJniBridge {
    vm: jni::JavaVM,
    bridge_class: jni::objects::GlobalRef,
}

static DIRECT_SLOT: OnceLock<Mutex<Option<crate::webdav::RunningDirectServer>>> = OnceLock::new();
static DIRECT_LAST_ERR: OnceLock<Mutex<String>> = OnceLock::new();

fn direct_slot() -> &'static Mutex<Option<crate::webdav::RunningDirectServer>> {
    DIRECT_SLOT.get_or_init(|| Mutex::new(None))
}

fn set_direct_error(msg: impl Into<String>) {
    let slot = DIRECT_LAST_ERR.get_or_init(|| Mutex::new(String::new()));
    if let Ok(mut g) = slot.lock() {
        *g = msg.into();
    }
}

pub fn stop_direct_server_internal() {
    let taken = direct_slot().lock().ok().and_then(|mut g| g.take());
    if let Some(srv) = taken {
        srv.stop();
    }
}

pub fn direct_status_json_internal() -> String {
    let status = direct_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.state.snapshot(true)));
    match status {
        Some(st) => serde_json::to_string(&st).unwrap_or_else(|_| r#"{"running":false}"#.into()),
        None => r#"{"running":false,"share_kind":"files","root_label":"","ftp_port":0,"expired":false,"cancelled":false,"completed":false,"active_streams":0,"current_file_bytes":0,"current_file_size":0,"bytes_transferred":0,"total_bytes":0,"speed_bps":0.0,"avg_speed_bps":0.0,"elapsed_secs":0,"completed_files":0,"total_files":0,"remaining_ttl_secs":0,"buffer_size_mb":2}"#.into(),
    }
}

/// JNI export: `PcDirectBridge.startDirectServer(configJson: String): Int` (returns bound port or -1 on error)
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_PcDirectBridge_startDirectServer<'local>(
    mut env: JNIEnv<'local>,
    thiz: jni::objects::JObject<'local>,
    config_json: JString<'local>,
) -> jint {
    set_direct_error("");
    let raw: String = match env.get_string(&config_json) {
        Ok(s) => s.into(),
        Err(e) => {
            set_direct_error(format!("Invalid config JSON string: {e}"));
            return -1;
        }
    };
    let config: crate::webdav::DirectTransferConfig = match serde_json::from_str(&raw) {
        Ok(c) => c,
        Err(e) => {
            set_direct_error(format!("Failed to parse PC Direct Transfer config: {e}"));
            return -1;
        }
    };

    let vm = match env.get_java_vm() {
        Ok(v) => v,
        Err(e) => {
            set_direct_error(format!("JavaVM unavailable: {e}"));
            return -1;
        }
    };
    // Kotlin `object` non-@JvmStatic external methods receive the singleton instance (`jobject`),
    // so resolve its `jclass` explicitly before invoking static callback methods.
    let bridge_cls = match env.get_object_class(&thiz) {
        Ok(c) => c,
        Err(e) => {
            set_direct_error(format!("Failed to resolve PcDirectBridge class: {e}"));
            return -1;
        }
    };
    let global_ref = match env.new_global_ref(&bridge_cls) {
        Ok(r) => r,
        Err(e) => {
            set_direct_error(format!("GlobalRef failed: {e}"));
            return -1;
        }
    };
    let bridge = std::sync::Arc::new(DirectJniBridge {
        vm,
        bridge_class: global_ref,
    });
    let bridge_list = bridge.clone();

    let opener: crate::webdav::FdOpener = std::sync::Arc::new(move |uri: &str| {
        #[cfg(unix)]
        {
            use std::os::unix::io::FromRawFd;
            let mut env = bridge
                .vm
                .attach_current_thread()
                .map_err(|e| format!("JNI attach failed: {e}"))?;
            let juri = env
                .new_string(uri)
                .map_err(|e| format!("JNI string failed: {e}"))?;
            let fd_val = env
                .call_static_method(
                    &bridge.bridge_class,
                    "openContentUriFd",
                    "(Ljava/lang/String;)I",
                    &[(&juri).into()],
                )
                .map_err(|e| format!("openContentUriFd call failed: {e}"))?
                .i()
                .map_err(|e| format!("openContentUriFd return error: {e}"))?;
            if fd_val < 0 {
                return Err("Android ContentResolver could not open selected file.".into());
            }
            // SAFETY: Kotlin called ParcelFileDescriptor.detachFd(), transferring sole ownership of fd to Rust.
            let file = unsafe { std::fs::File::from_raw_fd(fd_val) };
            Ok(file)
        }
        #[cfg(not(unix))]
        {
            let _ = uri;
            Err("Android ContentResolver FD opening is only available on Android.".into())
        }
    });

    let lister: crate::webdav::TreeLister = std::sync::Arc::new(move |tree_uri: &str, rel_path: &str| {
        let mut env = bridge_list
            .vm
            .attach_current_thread()
            .map_err(|e| format!("JNI attach failed: {e}"))?;
        let jtree = env
            .new_string(tree_uri)
            .map_err(|e| format!("JNI string failed: {e}"))?;
        let jrel = env
            .new_string(rel_path)
            .map_err(|e| format!("JNI string failed: {e}"))?;
        let res_obj = env
            .call_static_method(
                &bridge_list.bridge_class,
                "listTreeDirJson",
                "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                &[(&jtree).into(), (&jrel).into()],
            )
            .map_err(|e| format!("listTreeDirJson call failed: {e}"))?
            .l()
            .map_err(|e| format!("listTreeDirJson return error: {e}"))?;
        let jstr = jni::objects::JString::from(res_obj);
        let raw_json: String = env
            .get_string(&jstr)
            .map_err(|e| format!("listTreeDirJson decode error: {e}"))?
            .into();
        let entries: Vec<crate::webdav::DavEntry> = serde_json::from_str(&raw_json)
            .map_err(|e| format!("Invalid folder listing JSON: {e}"))?;
        Ok(entries)
    });

    stop_direct_server_internal();
    match crate::webdav::start_direct_server_with_lister(config, opener, Some(lister)) {
        Ok(srv) => {
            let port = srv.state.port as jint;
            if let Ok(mut g) = direct_slot().lock() {
                *g = Some(srv);
            }
            port
        }
        Err(e) => {
            error!("PC Direct Transfer failed to start: {e}");
            set_direct_error(e);
            -1
        }
    }
}

/// JNI export: `PcDirectBridge.getDirectStatusJson(): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_PcDirectBridge_getDirectStatusJson<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jni::sys::jstring {
    env.new_string(direct_status_json_internal())
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `PcDirectBridge.getDirectLastError(): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_PcDirectBridge_getDirectLastError<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jni::sys::jstring {
    let msg = DIRECT_LAST_ERR
        .get_or_init(|| Mutex::new(String::new()))
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    env.new_string(msg)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `PcDirectBridge.drainDirectHistoryJson(): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_PcDirectBridge_drainDirectHistoryJson<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jni::sys::jstring {
    let events = direct_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.state.drain_history()))
        .unwrap_or_default();
    let raw = serde_json::to_string(&events).unwrap_or_else(|_| "[]".into());
    env.new_string(raw)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `PcDirectBridge.stopDirectServer()`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_PcDirectBridge_stopDirectServer<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    stop_direct_server_internal();
}
