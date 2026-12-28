use std::convert::Infallible;
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::stream;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::{broadcast, RwLock};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt as _;

use crate::config::{detect_network_interfaces, platform_label, BeamDropConfig};
use crate::crypto::{ct_eq, PairingManager};
use crate::discovery::DiscoveryService;
use crate::peer_protocol::{send_encrypted_to_peer, PeerSendOptions};
use crate::qr::render_svg_qr;
use crate::transfer::{
    compute_file_sha256, InitFileRequest, TransferEvent, TransferManager, TransferPurpose,
    TransferStatus,
};
use crate::{BeamDropError, NodeStatus};

const INDEX_HTML: &str = include_str!("../ui/index.html");
const STYLES_CSS: &str = include_str!("../ui/styles.css");
const APP_JS: &str = include_str!("../ui/app.js");
const SESSION_COOKIE_NAME: &str = "beamdrop_session";
const HOST_COOKIE_NAME: &str = "beamdrop_host";

pub struct AppState {
    pub config: RwLock<BeamDropConfig>,
    pub http_port: u16,
    pub peer_port: u16,
    pub pairing: Arc<PairingManager>,
    pub transfers: Arc<TransferManager>,
    pub discovery: Arc<DiscoveryService>,
    pub shutdown_tx: broadcast::Sender<()>,
}

impl AppState {
    pub fn new(
        config: BeamDropConfig,
        http_port: u16,
        peer_port: u16,
        pairing: Arc<PairingManager>,
        transfers: Arc<TransferManager>,
        discovery: Arc<DiscoveryService>,
        shutdown_tx: broadcast::Sender<()>,
    ) -> Self {
        Self {
            config: RwLock::new(config),
            http_port,
            peer_port,
            pairing,
            transfers,
            discovery,
            shutdown_tx,
        }
    }

    pub async fn primary_ip(&self) -> Option<String> {
        detect_network_interfaces().into_iter().next().map(|i| i.ip)
    }

    pub async fn node_status(&self) -> NodeStatus {
        let cfg = self.config.read().await.clone();
        let interfaces = detect_network_interfaces();
        let has_wifi_or_hotspot = interfaces.iter().any(|i| i.score >= 0);
        let has_hotspot_active = interfaces.iter().any(|i| i.is_hotspot_likely);
        let primary_ip = interfaces.first().map(|i| i.ip.clone());
        let p_status = self.pairing.status().await;
        let host_token = self.pairing.host_token().await;
        let receive_dir = self.transfers.receive_dir().await;
        let require_manual = self.transfers.require_manual_approval().await;

        let host_for_url = primary_ip.as_deref().unwrap_or("127.0.0.1");
        let connect_url = format!("http://{}:{}/", host_for_url, self.http_port);
        let pair_url = format!(
            "http://{}:{}/?pair={}",
            host_for_url, self.http_port, p_status.qr_token
        );

        NodeStatus {
            device_id: cfg.device_id,
            device_name: cfg.device_name,
            platform: platform_label(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            http_port: self.http_port,
            peer_port: self.peer_port,
            discovery_port: cfg.discovery_port,
            receive_dir: receive_dir.display().to_string(),
            primary_ip,
            connect_url,
            pair_url,
            pin: p_status.pin,
            host_token,
            require_manual_approval: require_manual,
            auto_rotate_pin: p_status.auto_rotate_pin,
            has_wifi_or_hotspot,
            has_hotspot_active,
            interfaces,
            paired_device_count: p_status.paired_device_count,
        }
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        // Static offline-embedded UI
        .route("/", get(serve_index))
        .route("/styles.css", get(serve_css))
        .route("/app.js", get(serve_js))
        .route("/favicon.ico", get(serve_favicon))
        // Public metadata
        .route("/api/info", get(api_info))
        // Pairing
        .route("/api/pairing/status", get(api_pairing_status))
        .route("/api/pairing/verify", post(api_pairing_verify))
        .route("/api/pairing/rotate", post(api_pairing_rotate))
        .route("/api/pairing/revoke", post(api_pairing_revoke))
        .route("/api/qr", get(api_qr))
        // Host control & settings
        .route("/api/host/state", get(api_host_state))
        .route("/api/host/settings", post(api_host_settings))
        .route("/api/host/shutdown", post(api_host_shutdown))
        // Discovery & peers
        .route("/api/peers", get(api_peers))
        .route("/api/peers/probe", post(api_peers_probe))
        // Transfers (chunked resume + SHA-256 verification)
        .route("/api/transfers", get(api_list_transfers))
        .route("/api/transfers/init", post(api_init_transfer))
        .route(
            "/api/transfers/{id}/files/{file_id}/chunks/{index}",
            put(api_upload_chunk),
        )
        .route(
            "/api/transfers/{id}/files/{file_id}/complete",
            post(api_complete_file),
        )
        .route("/api/transfers/{id}/approve", post(api_approve_transfer))
        .route("/api/transfers/{id}/reject", post(api_reject_transfer))
        .route("/api/transfers/{id}/pause", post(api_pause_transfer))
        .route("/api/transfers/{id}/resume", post(api_resume_transfer))
        .route("/api/transfers/{id}/cancel", post(api_cancel_transfer))
        // Shared files (zero-install browser download w/ Range resume)
        .route("/api/shared", get(api_list_shared))
        .route("/api/shared/register", post(api_register_shared))
        .route("/api/shared/{id}", delete(api_delete_shared))
        .route("/api/shared/{id}/download", get(api_download_shared))
        // Encrypted native peer push triggered from host UI
        .route("/api/peer-send", post(api_peer_send))
        // Real-time SSE events
        .route("/api/events", get(api_events))
        .layer(DefaultBodyLimit::max(17 * 1024 * 1024))
        .with_state(state)
}

// ---------- Auth & Role helpers ----------

fn is_loopback_host_header(headers: &HeaderMap) -> bool {
    let Some(raw) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host_only = if raw.starts_with('[') {
        raw.split(']').next().map(|s| format!("{}]", s)).unwrap_or_default()
    } else {
        raw.split(':').next().unwrap_or("").to_string()
    };
    let lower = host_only.to_ascii_lowercase();
    matches!(lower.as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

fn is_local_host_request(addr: &SocketAddr, headers: &HeaderMap) -> bool {
    addr.ip().is_loopback() && is_loopback_host_header(headers)
}

fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let prefix = format!("{}=", name);
    let cookie_hdr = headers.get(header::COOKIE).and_then(|v| v.to_str().ok())?;
    for part in cookie_hdr.split(';') {
        let kv = part.trim();
        if let Some(val) = kv.strip_prefix(&prefix) {
            if !val.trim().is_empty() {
                return Some(val.trim().to_string());
            }
        }
    }
    None
}

fn is_loopback_origin_if_present(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let lower = origin.trim().to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host_only = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .map(|s| format!("{}]", s))
            .unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or("").to_string()
    };
    matches!(host_only.as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

fn extract_host_token(headers: &HeaderMap) -> Option<String> {
    if let Some(tok) = headers
        .get("x-beamdrop-host-token")
        .and_then(|v| v.to_str().ok())
    {
        if !tok.trim().is_empty() {
            return Some(tok.trim().to_string());
        }
    }
    extract_cookie(headers, HOST_COOKIE_NAME)
}

async fn require_host_admin(
    state: &AppState,
    addr: &SocketAddr,
    headers: &HeaderMap,
) -> Result<(), Response> {
    if !is_local_host_request(addr, headers) || !is_loopback_origin_if_present(headers) {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "Host-only endpoint. Open BeamDrop locally on the host device.",
        ));
    }
    let candidate = extract_host_token(headers).unwrap_or_default();
    if !state.pairing.verify_host_token(&candidate).await {
        return Err(err_json(
            StatusCode::FORBIDDEN,
            "Missing or invalid local host token.",
        ));
    }
    Ok(())
}

fn extract_session_token(headers: &HeaderMap) -> Option<String> {
    if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(tok) = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")) {
            let trimmed = tok.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    if let Some(tok) = headers.get("x-beamdrop-token").and_then(|v| v.to_str().ok()) {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    extract_cookie(headers, SESSION_COOKIE_NAME)
}

enum CallerRole {
    Host,
    Remote {
        token: String,
        client_name: String,
    },
}

async fn require_host_or_paired(
    state: &AppState,
    addr: &SocketAddr,
    headers: &HeaderMap,
) -> Result<CallerRole, Response> {
    if is_local_host_request(addr, headers) && is_loopback_origin_if_present(headers) {
        if let Some(ht) = extract_host_token(headers) {
            if state.pairing.verify_host_token(&ht).await {
                return Ok(CallerRole::Host);
            }
        }
    }

    if let Some(tok) = extract_session_token(headers) {
        if let Some(sess) = state.pairing.validate_session(&tok).await {
            return Ok(CallerRole::Remote {
                token: sess.token,
                client_name: sess.client_name,
            });
        }
    }

    Err(err_json(
        StatusCode::UNAUTHORIZED,
        "Pairing required. Enter the 6-digit PIN shown on the host screen.",
    ))
}

fn security_headers(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": msg.into() })),
    )
        .into_response()
}

fn map_err(err: BeamDropError) -> Response {
    match err {
        BeamDropError::Auth(m) => err_json(StatusCode::UNAUTHORIZED, m),
        BeamDropError::RateLimited(secs) => {
            let mut resp = err_json(
                StatusCode::TOO_MANY_REQUESTS,
                format!("Too many attempts. Retry in {}s.", secs),
            );
            if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, v);
            }
            resp
        }
        BeamDropError::NotFound(m) => err_json(StatusCode::NOT_FOUND, m),
        BeamDropError::InvalidPath(m) | BeamDropError::BadRequest(m) => {
            err_json(StatusCode::BAD_REQUEST, m)
        }
        BeamDropError::ChecksumMismatch { expected, actual } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error": "SHA-256 checksum mismatch",
                "expected": expected,
                "actual": actual,
            })),
        )
            .into_response(),
        BeamDropError::Cancelled(m) => err_json(StatusCode::CONFLICT, m),
        BeamDropError::Io(m) | BeamDropError::Protocol(m) | BeamDropError::Crypto(m) => {
            err_json(StatusCode::INTERNAL_SERVER_ERROR, m)
        }
    }
}

// ---------- Static embedded UI ----------

async fn serve_index(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let is_host = is_local_host_request(&addr, &headers);
    let role = if is_host { "host" } else { "remote" };
    let rendered = INDEX_HTML.replace("__BEAMDROP_ROLE__", role);

    let mut resp = Html(rendered).into_response();
    if is_host {
        let host_token = state.pairing.host_token().await;
        let cookie = format!(
            "{}={}; HttpOnly; SameSite=Strict; Path=/",
            HOST_COOKIE_NAME, host_token
        );
        if let Ok(val) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().append(header::SET_COOKIE, val);
        }
    }
    resp.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'",
        ),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    security_headers(resp)
}

async fn serve_favicon() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

async fn serve_css() -> Response {
    let mut resp = (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        STYLES_CSS,
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    security_headers(resp)
}

async fn serve_js() -> Response {
    let mut resp = (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        APP_JS,
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    security_headers(resp)
}

// ---------- API handlers ----------

async fn api_info(State(state): State<Arc<AppState>>) -> Response {
    let cfg = state.config.read().await.clone();
    let ifaces = detect_network_interfaces();
    Json(serde_json::json!({
        "device_id": cfg.device_id,
        "device_name": cfg.device_name,
        "platform": platform_label(),
        "version": env!("CARGO_PKG_VERSION"),
        "http_port": state.http_port,
        "peer_port": state.peer_port,
        "primary_ip": ifaces.first().map(|i| i.ip.clone()),
        "chunk_size": state.transfers.chunk_size().await,
        "tls": false,
        "e2e_peer_crypto": "X25519 + HKDF-SHA256 + ChaCha20-Poly1305",
    }))
    .into_response()
}

async fn api_pairing_status(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let is_host = is_local_host_request(&addr, &headers)
        && headers
            .get("x-beamdrop-host-token")
            .and_then(|v| v.to_str().ok())
            .is_some();
    let tok = extract_session_token(&headers);
    let status = state
        .pairing
        .remote_status(&addr.ip().to_string(), tok.as_deref(), is_host)
        .await;
    Json(status).into_response()
}

#[derive(Deserialize)]
struct VerifyPairingReq {
    pin: Option<String>,
    qr_token: Option<String>,
    client_name: Option<String>,
}

async fn api_pairing_verify(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<VerifyPairingReq>,
) -> Response {
    let client_ip = addr.ip().to_string();
    let name = req.client_name.unwrap_or_default();
    match state
        .pairing
        .verify_and_issue_session(
            req.pin.as_deref(),
            req.qr_token.as_deref(),
            name.clone(),
            client_ip.clone(),
        )
        .await
    {
        Ok((session, _rotated)) => {
            let p_status = state.pairing.status().await;
            state.transfers.emit(TransferEvent::PairingUpdated {
                paired_device_count: p_status.paired_device_count,
            });

            let cookie = format!(
                "{}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200",
                SESSION_COOKIE_NAME, session.token
            );
            let mut resp = Json(serde_json::json!({
                "ok": true,
                "token": session.token,
                "client_name": session.client_name,
            }))
            .into_response();
            if let Ok(val) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().append(header::SET_COOKIE, val);
            }
            resp
        }
        Err(err) => {
            state.transfers.emit(TransferEvent::PinAlert {
                message: format!("Failed pairing attempt from {}: {}", client_ip, err),
            });
            map_err(err)
        }
    }
}

async fn api_pairing_rotate(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    let (pin, _) = state.pairing.rotate_pin().await;
    let p_status = state.pairing.status().await;
    state.transfers.emit(TransferEvent::PairingUpdated {
        paired_device_count: p_status.paired_device_count,
    });
    Json(serde_json::json!({ "ok": true, "pin": pin })).into_response()
}

async fn api_pairing_revoke(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    let count = state.pairing.revoke_all_sessions().await;
    state.transfers.emit(TransferEvent::PairingUpdated {
        paired_device_count: 0,
    });
    Json(serde_json::json!({ "ok": true, "revoked": count })).into_response()
}

async fn api_qr(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    let status = state.node_status().await;
    match render_svg_qr(&status.pair_url) {
        Ok(svg) => (
            [(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")],
            svg,
        )
            .into_response(),
        Err(e) => map_err(e),
    }
}

async fn api_host_state(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    let mut status = state.node_status().await;
    // Never needlessly echo host_token in JSON body.
    status.host_token.clear();
    let sessions = state.pairing.list_sessions().await;
    Json(serde_json::json!({
        "status": status,
        "paired_sessions": sessions,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct HostSettingsReq {
    device_name: Option<String>,
    require_manual_approval: Option<bool>,
    auto_rotate_pin: Option<bool>,
    receive_dir: Option<String>,
}

async fn api_host_settings(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<HostSettingsReq>,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    if let Some(name) = req.device_name {
        let trimmed: String = name.trim().chars().take(48).collect();
        if !trimmed.is_empty() {
            state.config.write().await.device_name = trimmed;
        }
    }
    if let Some(val) = req.require_manual_approval {
        state.transfers.set_require_manual_approval(val).await;
        state.config.write().await.require_manual_approval = val;
    }
    if let Some(val) = req.auto_rotate_pin {
        state.pairing.set_auto_rotate(val).await;
        state.config.write().await.auto_rotate_pin = val;
    }
    if let Some(dir) = req.receive_dir {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            let pb = PathBuf::from(trimmed);
            if let Err(e) = state.transfers.set_receive_dir(pb.clone()).await {
                return map_err(e);
            }
            state.config.write().await.receive_dir = pb;
        }
    }
    let mut status = state.node_status().await;
    status.host_token.clear();
    Json(serde_json::json!({ "ok": true, "status": status })).into_response()
}

async fn api_host_shutdown(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    let tx = state.shutdown_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = tx.send(());
    });
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn api_peers(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_host_or_paired(&state, &addr, &headers).await {
        return r;
    }
    let peers = state.discovery.list_peers().await;
    Json(serde_json::json!({ "peers": peers })).into_response()
}

#[derive(Deserialize)]
struct ProbePeerReq {
    address: String,
}

async fn api_peers_probe(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<ProbePeerReq>,
) -> Response {
    if let Err(r) = require_host_or_paired(&state, &addr, &headers).await {
        return r;
    }
    match state.discovery.probe_manual(&req.address).await {
        Ok(peer) => {
            state.transfers.emit(TransferEvent::PeersUpdated);
            Json(serde_json::json!({ "ok": true, "peer": peer })).into_response()
        }
        Err(e) => map_err(e),
    }
}

async fn api_list_transfers(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let role = match require_host_or_paired(&state, &addr, &headers).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let filter = match &role {
        CallerRole::Host => None,
        CallerRole::Remote { token, .. } => Some(token.as_str()),
    };
    let list = state.transfers.list_transfers(filter).await;
    Json(serde_json::json!({ "transfers": list })).into_response()
}

#[derive(Deserialize)]
struct InitTransferReq {
    chunk_size: Option<usize>,
    purpose: Option<TransferPurpose>,
    files: Vec<InitFileRequest>,
}

async fn api_init_transfer(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<InitTransferReq>,
) -> Response {
    let role = match require_host_or_paired(&state, &addr, &headers).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let requested_purpose = req.purpose.unwrap_or(TransferPurpose::Receive);
    if requested_purpose == TransferPurpose::Share && !matches!(role, CallerRole::Host) {
        return err_json(
            StatusCode::FORBIDDEN,
            "Only the host device can publish files to Shared Outbox.",
        );
    }
    let (peer_name, owner_token, force_active) = match role {
        CallerRole::Host => ("Local Host".to_string(), None, true),
        CallerRole::Remote { token, client_name } => (client_name, Some(token), false),
    };
    match state
        .transfers
        .init_incoming_transfer_with_purpose(
            peer_name,
            addr.ip().to_string(),
            if requested_purpose == TransferPurpose::Share {
                "host-outbox".to_string()
            } else {
                "http-pin-session".to_string()
            },
            owner_token,
            req.chunk_size,
            force_active,
            requested_purpose,
            req.files,
        )
        .await
    {
        Ok(res) => Json(res).into_response(),
        Err(e) => map_err(e),
    }
}

async fn ensure_transfer_access(
    state: &AppState,
    addr: &SocketAddr,
    headers: &HeaderMap,
    transfer_id: &str,
) -> Result<(), Response> {
    let role = require_host_or_paired(state, addr, headers).await?;
    let Some(rec) = state.transfers.get_transfer(transfer_id).await else {
        return Err(err_json(StatusCode::NOT_FOUND, "transfer not found"));
    };
    match role {
        CallerRole::Host => Ok(()),
        CallerRole::Remote { token, .. } => {
            if rec.owner_token.as_deref() == Some(token.as_str()) {
                Ok(())
            } else {
                Err(err_json(StatusCode::FORBIDDEN, "access denied"))
            }
        }
    }
}

async fn api_upload_chunk(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath((id, file_id, index)): AxumPath<(String, String, u64)>,
    body: Bytes,
) -> Response {
    if let Err(r) = ensure_transfer_access(&state, &addr, &headers, &id).await {
        return r;
    }
    let chunk_sha = headers
        .get("x-chunk-sha256")
        .and_then(|v| v.to_str().ok());
    match state
        .transfers
        .write_chunk(&id, &file_id, index, &body, chunk_sha)
        .await
    {
        Ok((bytes_received, file_ready)) => Json(serde_json::json!({
            "ok": true,
            "chunk_index": index,
            "bytes_received": bytes_received,
            "file_ready": file_ready,
        }))
        .into_response(),
        Err(e) => map_err(e),
    }
}

#[derive(Deserialize)]
struct CompleteFileReq {
    expected_sha256: Option<String>,
}

async fn api_complete_file(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath((id, file_id)): AxumPath<(String, String)>,
    body: Option<Json<CompleteFileReq>>,
) -> Response {
    if let Err(r) = ensure_transfer_access(&state, &addr, &headers, &id).await {
        return r;
    }
    let expected = body.and_then(|b| b.0.expected_sha256);
    match state
        .transfers
        .finalize_file(&id, &file_id, expected.as_deref())
        .await
    {
        Ok(file) => Json(serde_json::json!({ "ok": true, "file": file })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn api_approve_transfer(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    match state
        .transfers
        .set_transfer_status(&id, TransferStatus::Active)
        .await
    {
        Ok(rec) => Json(serde_json::json!({ "ok": true, "transfer": rec })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn api_reject_transfer(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    match state
        .transfers
        .set_transfer_status(&id, TransferStatus::Rejected)
        .await
    {
        Ok(rec) => Json(serde_json::json!({ "ok": true, "transfer": rec })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn api_pause_transfer(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(r) = ensure_transfer_access(&state, &addr, &headers, &id).await {
        return r;
    }
    match state
        .transfers
        .set_transfer_status(&id, TransferStatus::Paused)
        .await
    {
        Ok(rec) => Json(serde_json::json!({ "ok": true, "transfer": rec })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn api_resume_transfer(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(r) = ensure_transfer_access(&state, &addr, &headers, &id).await {
        return r;
    }
    match state
        .transfers
        .set_transfer_status(&id, TransferStatus::Active)
        .await
    {
        Ok(rec) => Json(serde_json::json!({ "ok": true, "transfer": rec })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn api_cancel_transfer(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(r) = ensure_transfer_access(&state, &addr, &headers, &id).await {
        return r;
    }
    match state
        .transfers
        .set_transfer_status(&id, TransferStatus::Cancelled)
        .await
    {
        Ok(rec) => Json(serde_json::json!({ "ok": true, "transfer": rec })).into_response(),
        Err(e) => map_err(e),
    }
}

// ---------- Shared downloads ----------

async fn api_list_shared(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = require_host_or_paired(&state, &addr, &headers).await {
        return r;
    }
    let items = state.transfers.list_shared().await;
    Json(serde_json::json!({ "items": items })).into_response()
}

#[derive(Deserialize)]
struct RegisterSharedReq {
    path: String,
}

async fn api_register_shared(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<RegisterSharedReq>,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    let pb = PathBuf::from(req.path.trim());
    match state.transfers.register_shared_path(&pb).await {
        Ok(items) => Json(serde_json::json!({ "ok": true, "items": items })).into_response(),
        Err(e) => map_err(e),
    }
}

async fn api_delete_shared(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    let removed = state.transfers.remove_shared(&id).await;
    Json(serde_json::json!({ "ok": removed })).into_response()
}

async fn api_download_shared(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let role = match require_host_or_paired(&state, &addr, &headers).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let Some(item) = state.transfers.get_shared(&id).await else {
        return err_json(StatusCode::NOT_FOUND, "shared item not found");
    };
    let meta = match tokio::fs::metadata(&item.disk_path).await {
        Ok(m) => m,
        Err(_) => return err_json(StatusCode::NOT_FOUND, "shared file no longer exists on disk"),
    };
    let total_len = meta.len();

    let (start, end, is_partial) = match headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        Some(r) => match parse_range_header(r, total_len) {
            Some((s, e)) => (s, e, true),
            None => {
                let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                if let Ok(v) = HeaderValue::from_str(&format!("bytes */{}", total_len)) {
                    resp.headers_mut().insert(header::CONTENT_RANGE, v);
                }
                return resp;
            }
        },
        None => (0, total_len.saturating_sub(1), false),
    };

    if matches!(role, CallerRole::Remote { .. }) && start == 0 {
        state.transfers.mark_shared_downloaded(&id).await;
    }

    let content_len = if total_len == 0 {
        0
    } else {
        end.saturating_sub(start) + 1
    };

    let mut file = match tokio::fs::File::open(&item.disk_path).await {
        Ok(f) => f,
        Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if start > 0 {
        if let Err(e) = file.seek(SeekFrom::Start(start)).await {
            return err_json(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
    }

    let body_stream = stream::unfold((file, content_len), |(mut f, mut rem)| async move {
        if rem == 0 {
            return None;
        }
        let to_read = (rem as usize).min(128 * 1024);
        let mut buf = vec![0u8; to_read];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                rem -= n as u64;
                Some((Ok::<Bytes, std::io::Error>(Bytes::from(buf)), (f, rem)))
            }
            Err(e) => Some((Err(e), (f, 0))),
        }
    });

    let mime = mime_guess::from_path(&item.name)
        .first_or_octet_stream()
        .to_string();
    let safe_name = item.name.replace(['"', '\r', '\n', '\\'], "_");
    let sha_hdr = match item.sha256 {
        Some(s) => Some(s),
        None if total_len <= 64 * 1024 * 1024 => compute_file_sha256(&item.disk_path).await.ok(),
        None => None,
    };

    let status = if is_partial {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };

    let mut resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, content_len.to_string())
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", safe_name),
        )
        .body(Body::from_stream(body_stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());

    if is_partial {
        if let Ok(v) = HeaderValue::from_str(&format!("bytes {}-{}/{}", start, end, total_len)) {
            resp.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    if let Some(sha) = sha_hdr {
        if let Ok(v) = HeaderValue::from_str(&sha) {
            resp.headers_mut().insert("x-content-sha256", v);
        }
    }
    security_headers(resp)
}

fn parse_range_header(hdr: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let spec = hdr.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (s_str, e_str) = spec.split_once('-')?;
    if s_str.is_empty() {
        let suffix = e_str.parse::<u64>().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start = s_str.parse::<u64>().ok()?;
    let end = if e_str.is_empty() {
        total - 1
    } else {
        e_str.parse::<u64>().ok()?.min(total - 1)
    };
    if start > end || start >= total {
        return None;
    }
    Some((start, end))
}

// ---------- Host-initiated encrypted peer send ----------

#[derive(Deserialize)]
struct PeerSendReq {
    target_addr: String,
    pin: String,
    paths: Vec<String>,
}

async fn api_peer_send(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<PeerSendReq>,
) -> Response {
    if let Err(r) = require_host_admin(&state, &addr, &headers).await {
        return r;
    }
    let cfg = state.config.read().await.clone();
    let paths: Vec<PathBuf> = req.paths.into_iter().map(PathBuf::from).collect();
    let opts = PeerSendOptions {
        target_addr: req.target_addr,
        pin: req.pin,
        sender_name: cfg.device_name,
        sender_id: cfg.device_id,
        paths,
        chunk_size: cfg.chunk_size,
    };
    let tm = state.transfers.clone();
    match send_encrypted_to_peer(opts, Some(tm), |_| {}).await {
        Ok(result) => Json(serde_json::json!({ "ok": true, "result": result })).into_response(),
        Err(e) => map_err(e),
    }
}

// ---------- SSE live stream ----------

async fn api_events(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let role = match require_host_or_paired(&state, &addr, &headers).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    let (is_host, owner_tok) = match role {
        CallerRole::Host => (true, None),
        CallerRole::Remote { token, .. } => (false, Some(token)),
    };

    let rx = state.transfers.subscribe();
    let initial = stream::once(async {
        Ok::<Event, Infallible>(Event::default().data(r#"{"type":"connected"}"#))
    });
    let live = BroadcastStream::new(rx).filter_map(move |item| {
        let Ok(ev) = item else {
            return None;
        };
        let allowed = match &ev {
            TransferEvent::TransferUpdated { transfer } => {
                is_host || (owner_tok.is_some() && transfer.owner_token == owner_tok)
            }
            TransferEvent::PinAlert { .. } | TransferEvent::PairingUpdated { .. } => is_host,
            TransferEvent::PeersUpdated | TransferEvent::SharedUpdated => true,
        };
        if !allowed {
            return None;
        }
        let payload = serde_json::to_string(&ev).ok()?;
        Some(Ok::<Event, Infallible>(Event::default().data(payload)))
    });

    let mut resp = Sse::new(futures_util::StreamExt::chain(initial, live))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)).text("ping"))
        .into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    resp.headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    resp
}

// Re-export helper for tests.
pub fn _verify_token_eq(a: &str, b: &str) -> bool {
    ct_eq(a.as_bytes(), b.as_bytes())
}
