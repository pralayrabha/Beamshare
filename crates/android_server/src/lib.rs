pub mod ftp;
pub mod mdns;
pub mod path_guard;
pub mod security;
pub mod server;
pub mod webdav;

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};
use std::task::{Context, Poll};
use std::thread::JoinHandle;
use std::time::Duration;

use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use mdns_sd::ServiceDaemon;
use shared::{
    FileExplorerError, HandshakeAck, HandshakeInit, NetworkChoice, SafeBleMetadata,
    WifiCredentialsPayload, PROTOCOL_VERSION,
};
use tokio::io::{AsyncRead, AsyncWrite, BufWriter, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tracing::{error, info};

use crate::mdns::{detect_local_ipv4_addrs, register_mdns_with_tls, DiscoveryBeacon};
use crate::security::{
    encode_safe_ble_metadata, generate_session_id, open_credentials, random_token_hex,
    seal_credentials, EphemeralKeyExchange, TlsIdentity, DEFAULT_SESSION_TTL_SECS,
};
use crate::server::{build_router, ServerState};

struct RunningServer {
    shutdown: CancellationToken,
    state: ServerState,
    mdns: Option<ServiceDaemon>,
    udp_beacon: Option<DiscoveryBeacon>,
    thread: Option<JoinHandle<()>>,
}

static SERVER_HANDLE: OnceLock<Mutex<Option<RunningServer>>> = OnceLock::new();
static PENDING_KX: OnceLock<Mutex<HashMap<String, EphemeralKeyExchange>>> = OnceLock::new();

fn server_slot() -> &'static Mutex<Option<RunningServer>> {
    SERVER_HANDLE.get_or_init(|| Mutex::new(None))
}

fn pending_kx_slot() -> &'static Mutex<HashMap<String, EphemeralKeyExchange>> {
    PENDING_KX.get_or_init(|| Mutex::new(HashMap::new()))
}

enum MaybeTlsStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<BufWriter<TcpStream>>>),
}

impl AsyncRead for MaybeTlsStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            MaybeTlsStream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            MaybeTlsStream::Tls(s) => Pin::new(&mut **s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MaybeTlsStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            MaybeTlsStream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            MaybeTlsStream::Tls(s) => Pin::new(&mut **s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            MaybeTlsStream::Plain(s) => Pin::new(s).poll_flush(cx),
            MaybeTlsStream::Tls(s) => Pin::new(&mut **s).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            MaybeTlsStream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            MaybeTlsStream::Tls(s) => Pin::new(&mut **s).poll_shutdown(cx),
        }
    }
}

struct MaybeTlsListener {
    rx: mpsc::Receiver<(MaybeTlsStream, SocketAddr)>,
    local_addr: SocketAddr,
}

impl MaybeTlsListener {
    fn spawn(
        listener: TcpListener,
        acceptor: Option<TlsAcceptor>,
        shutdown: CancellationToken,
    ) -> io::Result<Self> {
        let local_addr = listener.local_addr()?;
        let (tx, rx) = mpsc::channel::<(MaybeTlsStream, SocketAddr)>(64);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    res = listener.accept() => {
                        match res {
                            Ok((stream, addr)) => {
                                let _ = stream.set_nodelay(true);
                                // Do not force SO_SNDBUF/SO_RCVBUF: on Linux/Android that sets
                                // SOCK_SNDBUF_LOCK/SOCK_RCVBUF_LOCK and clamps to 2 * wmem_max
                                // (often 256-512 KiB), capping download speed at ~13-17 MB/s while
                                // leaving client uploads (auto-tuned) at 45+ MB/s. On Windows it
                                // disables Winsock dynamic send buffering.
                                let acc = acceptor.clone();
                                let tx_c = tx.clone();
                                tokio::spawn(async move {
                                    // Peek first byte: 0x16 == TLS ClientHello handshake record.
                                    let mut first = [0u8; 1];
                                    let is_tls = matches!(
                                        tokio::time::timeout(
                                            Duration::from_secs(3),
                                            stream.peek(&mut first),
                                        )
                                        .await,
                                        Ok(Ok(1)) if first[0] == 0x16
                                    );
                                    let wrapped = if is_tls {
                                        let Some(tls_acc) = acc else { return; };
                                        // Coalesce 16 KiB TLS records into 1 MiB kernel writes for Wi-Fi throughput.
                                        let buffered = BufWriter::with_capacity(1024 * 1024, stream);
                                        match tokio::time::timeout(
                                            Duration::from_secs(6),
                                            tls_acc.accept(buffered),
                                        )
                                        .await
                                        {
                                            Ok(Ok(ts)) => MaybeTlsStream::Tls(Box::new(ts)),
                                            _ => return,
                                        }
                                    } else {
                                        MaybeTlsStream::Plain(stream)
                                    };
                                    let _ = tx_c.send((wrapped, addr)).await;
                                });
                            }
                            Err(e) => {
                                error!("Accept error: {e}");
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }
        });
        Ok(Self { rx, local_addr })
    }
}

impl axum::serve::Listener for MaybeTlsListener {
    type Io = MaybeTlsStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(pair) => pair,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local_addr)
    }
}

/// Starts the Tokio multi-threaded Axum server (dual-mode TLS 1.3 + plain Range fallback),
/// mDNS broadcaster (with public TLS cert fingerprint), and UDP LAN/hotspot beacon.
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

    let device_name = detect_device_name();
    let san_ips: Vec<String> = detect_local_ipv4_addrs()
        .into_iter()
        .map(|i| i.to_string())
        .collect();
    let tls_identity = TlsIdentity::generate(&device_name, &san_ips).ok();
    let tls_fp = tls_identity
        .as_ref()
        .map(|t| t.cert_fingerprint.clone())
        .unwrap_or_default();
    let tls_acceptor = tls_identity
        .as_ref()
        .map(|t| TlsAcceptor::from(t.server_config.clone()));

    let bind_addr = SocketAddr::from(([0, 0, 0, 0], port));
    let shutdown = CancellationToken::new();
    let shutdown_task = shutdown.clone();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .build()
        .map_err(|e| FileExplorerError::Server(format!("Failed to build Tokio runtime: {e}")))?;

    let state = ServerState::with_security(canonical_root, trimmed_pin, tls_fp.clone(), device_name.clone());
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
                let maybe_tls = match MaybeTlsListener::spawn(listener, tls_acceptor, shutdown_task.clone()) {
                    Ok(l) => l,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("Listener init failed: {e}")));
                        return;
                    }
                };
                info!("X-Share v{PROTOCOL_VERSION} server listening on 0.0.0.0:{bound_port} (TLS ready={})", !tls_fp.is_empty());
                let _ = ready_tx.send(Ok(bound_port));

                let serve_res = axum::serve(maybe_tls, router)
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

    let advertised_fp = state_handle.tls_fp.as_str().to_string();
    let mdns = register_mdns_with_tls(&device_name, bound_port, &advertised_fp);
    let udp_beacon = DiscoveryBeacon::start_with_tls(&device_name, bound_port, &advertised_fp);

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

/// Returns whether a client is currently connected to the server.
pub fn is_client_connected() -> bool {
    server_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.state.is_client_connected()))
        .unwrap_or(false)
}

/// Returns the active 6-digit pairing PIN (empty in PIN-free negotiated mode).
pub fn current_pin() -> String {
    server_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.state.current_pin()))
        .unwrap_or_default()
}

/// Returns the active server's ephemeral TLS certificate SHA-256 fingerprint.
pub fn current_tls_fingerprint() -> String {
    server_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.state.tls_fp.as_str().to_string()))
        .unwrap_or_default()
}

/// Returns the active server's temporary session identifier.
pub fn current_session_id() -> String {
    server_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.state.session_id.as_str().to_string()))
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

/// Gracefully stops the server, expires all temporary credentials, and stops mDNS/UDP beacons.
pub fn stop_server() {
    let taken = server_slot().lock().ok().and_then(|mut g| g.take());
    if let Some(mut srv) = taken {
        srv.state.session_tokens.revoke_all();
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
    if let Ok(mut pending) = pending_kx_slot().lock() {
        pending.clear();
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

/// JNI export: `RustServerBridge.getTlsFingerprint(): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_getTlsFingerprint<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jni::sys::jstring {
    env.new_string(current_tls_fingerprint())
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `RustServerBridge.getSessionId(): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_getSessionId<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jni::sys::jstring {
    env.new_string(current_session_id())
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `RustServerBridge.createBleAdvertisementJson(hosting: Boolean, hotspotCapable: Boolean): String`
/// Strictly excludes Wi-Fi passwords and pairing tokens.
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_createBleAdvertisementJson<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    hosting: jboolean,
    hotspot_capable: jboolean,
) -> jni::sys::jstring {
    let sid = current_session_id();
    let session_tag: String = if sid.is_empty() {
        generate_session_id()
    } else {
        sid
    }
    .chars()
    .take(8)
    .collect();
    let fp = current_tls_fingerprint();
    let meta = SafeBleMetadata {
        session_tag,
        device_name: detect_device_name(),
        platform: crate::mdns::current_platform().to_string(),
        hosting: hosting == JNI_TRUE,
        hotspot_capable: hotspot_capable == JNI_TRUE,
        pub_fp_hex: fp.chars().take(16).collect(),
    };
    let json = encode_safe_ble_metadata(&meta).unwrap_or_else(|_| "{}".into());
    env.new_string(json)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `RustServerBridge.createHandshakeInitJson(clientName: String, platform: String): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_createHandshakeInitJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    client_name: JString<'local>,
    platform: JString<'local>,
) -> jni::sys::jstring {
    let name: String = env.get_string(&client_name).map(Into::into).unwrap_or_default();
    let plat: String = env.get_string(&platform).map(Into::into).unwrap_or_default();
    let out = match EphemeralKeyExchange::generate() {
        Ok(kx) => {
            let sid = generate_session_id();
            let pub_hex = kx.public_hex.clone();
            if let Ok(mut g) = pending_kx_slot().lock() {
                if g.len() > 16 {
                    g.clear();
                }
                g.insert(sid.clone(), kx);
            }
            let init = HandshakeInit {
                session_id: sid,
                client_name: name,
                platform: plat,
                client_pub_x25519_hex: pub_hex,
                protocol: PROTOCOL_VERSION,
            };
            serde_json::to_string(&init).unwrap_or_default()
        }
        Err(_) => String::new(),
    };
    env.new_string(out)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `RustServerBridge.acceptHandshakeAndSealWifiJson(initJson, ssid, password, hostIp, port, networkChoice): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_acceptHandshakeAndSealWifiJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    init_json: JString<'local>,
    ssid: JString<'local>,
    password: JString<'local>,
    host_ip: JString<'local>,
    port: jint,
    network_choice: JString<'local>,
) -> jni::sys::jstring {
    let raw_init: String = env.get_string(&init_json).map(Into::into).unwrap_or_default();
    let ssid_s: String = env.get_string(&ssid).map(Into::into).unwrap_or_default();
    let pass_s: String = env.get_string(&password).map(Into::into).unwrap_or_default();
    let ip_s: String = env.get_string(&host_ip).map(Into::into).unwrap_or_default();
    let choice_s: String = env.get_string(&network_choice).map(Into::into).unwrap_or_default();
    let port_u16 = u16::try_from(port).unwrap_or(shared::DEFAULT_PORT);

    let choice = match choice_s.trim() {
        "existing_wifi" => NetworkChoice::ExistingWifi,
        "wifi_direct" => NetworkChoice::WifiDirect,
        "windows_mobile_hotspot" => NetworkChoice::WindowsMobileHotspot,
        _ => NetworkChoice::AndroidLocalOnlyHotspot,
    };

    let result_json = (|| -> Result<String, String> {
        let init: HandshakeInit = serde_json::from_str(&raw_init)
            .map_err(|e| format!("Invalid HandshakeInit: {e}"))?;
        let kx = EphemeralKeyExchange::generate()?;
        let server_pub = kx.public_hex.clone();
        let (aead_key, pairing_token) = kx.derive_keys(&init.client_pub_x25519_hex, &init.session_id)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let expires_unix = now.saturating_add(DEFAULT_SESSION_TTL_SECS);
        let stream_tok = server_slot()
            .lock()
            .ok()
            .and_then(|g| {
                g.as_ref().map(|srv| {
                    srv.state.session_tokens.register(
                        init.session_id.clone(),
                        pairing_token.to_string(),
                        DEFAULT_SESSION_TTL_SECS,
                    );
                    srv.state.current_stream_token()
                })
            })
            .unwrap_or_else(|| random_token_hex(16));
        let tls_fp = current_tls_fingerprint();
        let creds = WifiCredentialsPayload {
            session_id: init.session_id.clone(),
            pairing_token: pairing_token.to_string(),
            stream_token: stream_tok,
            ssid: ssid_s,
            password: pass_s,
            host_ip: ip_s,
            port: port_u16,
            tls_fp: tls_fp.clone(),
            expires_unix,
            network_choice: choice,
        };
        let encrypted_session = seal_credentials(&aead_key, &init.session_id, &creds)?;
        let ack = HandshakeAck {
            session_id: init.session_id,
            server_name: detect_device_name(),
            platform: crate::mdns::current_platform().to_string(),
            server_pub_x25519_hex: server_pub,
            tls_fp: tls_fp.clone(),
            protocol: PROTOCOL_VERSION,
            expires_unix,
            capabilities: crate::security::current_capabilities(!tls_fp.is_empty()),
            encrypted_session,
        };
        serde_json::to_string(&ack).map_err(|e| format!("Serialize ack failed: {e}"))
    })()
    .unwrap_or_default();

    env.new_string(result_json)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// JNI export: `RustServerBridge.openHandshakeAckAndCredentialsJson(ackJson: String): String`
#[no_mangle]
pub extern "system" fn Java_app_beamshare_explorer_RustServerBridge_openHandshakeAckAndCredentialsJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    ack_json: JString<'local>,
) -> jni::sys::jstring {
    let raw_ack: String = env.get_string(&ack_json).map(Into::into).unwrap_or_default();
    let result_json = (|| -> Result<String, String> {
        let ack: HandshakeAck = serde_json::from_str(&raw_ack)
            .map_err(|e| format!("Invalid HandshakeAck: {e}"))?;
        let kx = pending_kx_slot()
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&ack.session_id))
            .ok_or_else(|| "Missing ephemeral handshake state".to_string())?;
        let (aead_key, _) = kx.derive_keys(&ack.server_pub_x25519_hex, &ack.session_id)?;
        let creds = open_credentials(&aead_key, &ack.session_id, &ack.encrypted_session)?;
        serde_json::to_string(&creds).map_err(|e| format!("Serialize creds failed: {e}"))
    })()
    .unwrap_or_default();
    env.new_string(result_json)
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
        None => r#"{"running":false,"share_kind":"files","root_label":"","ftp_port":0,"expired":false,"cancelled":false,"completed":false,"active_streams":0,"current_file_bytes":0,"current_file_size":0,"bytes_transferred":0,"total_bytes":0,"speed_bps":0.0,"avg_speed_bps":0.0,"elapsed_secs":0,"completed_files":0,"total_files":0,"remaining_ttl_secs":0,"buffer_size_mb":4}"#.into(),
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
