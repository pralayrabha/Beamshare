use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use android_server::security::{
    build_pinned_tls_client_config, ct_eq_str, generate_session_id, open_credentials,
    EphemeralKeyExchange,
};
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use reqwest::StatusCode;
use sha2::{Digest, Sha256};
use shared::{
    ApiErrorBody, FileEntry, FileHashResponse, HandshakeAck, HandshakeInit, MoveCopyRequest,
    AUTH_PIN_HEADER, FILE_SHA256_HEADER, PROTOCOL_VERSION, SESSION_ID_HEADER, SESSION_TOKEN_HEADER,
};
use tokio_util::io::ReaderStream;

const IO_BUF_SIZE: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct TransferProgress {
    pub is_upload: bool,
    pub is_move: bool,
    pub dest_label: String,
    pub file_name: String,
    pub file_index: usize,
    pub total_files: usize,
    pub bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub eta_secs: Option<u64>,
}

fn update_progress(
    slot: &Arc<Mutex<Option<TransferProgress>>>,
    gen_slot: &Arc<AtomicU64>,
    my_gen: u64,
    p: TransferProgress,
) {
    if gen_slot.load(Ordering::Acquire) != my_gen {
        return;
    }
    if let Ok(mut g) = slot.lock() {
        if gen_slot.load(Ordering::Acquire) == my_gen {
            *g = Some(p);
        }
    }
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

struct CountingStream {
    inner: ReaderStream<tokio::fs::File>,
    sent: u64,
    bytes_since_check: u64,
    total: u64,
    file_name: String,
    file_index: usize,
    total_files: usize,
    started: Instant,
    last_update: Instant,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<TransferProgress>>>,
    gen_slot: Arc<AtomicU64>,
    my_gen: u64,
    hasher: Arc<Mutex<Sha256>>,
}

const PROGRESS_CHECK_BYTES: u64 = 512 * 1024;

impl futures_util::Stream for CountingStream {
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
            if let Ok(mut h) = self.hasher.lock() {
                h.update(chunk);
            }
            let n = chunk.len() as u64;
            self.sent = self.sent.saturating_add(n);
            self.bytes_since_check = self.bytes_since_check.saturating_add(n);
            if self.bytes_since_check >= PROGRESS_CHECK_BYTES || self.sent >= self.total {
                self.bytes_since_check = 0;
                if self.last_update.elapsed().as_millis() >= 80 || self.sent >= self.total {
                    let (speed_bps, eta_secs) = compute_speed_eta(self.sent, self.total, self.started);
                    self.last_update = Instant::now();
                    update_progress(
                        &self.progress,
                        &self.gen_slot,
                        self.my_gen,
                        TransferProgress {
                            is_upload: true,
                            is_move: false,
                            dest_label: String::new(),
                            file_name: self.file_name.clone(),
                            file_index: self.file_index,
                            total_files: self.total_files,
                            bytes: self.sent,
                            total_bytes: self.total,
                            speed_bps,
                            eta_secs,
                        },
                    );
                }
            }
        }
        res
    }
}

#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    pub base_url: String,
    /// Separate plain HTTP base URL used strictly for external media players that reject
    /// ephemeral self-signed certificates; protected by the short-lived random `?token=`.
    stream_base_url: String,
    pin: String,
    session_id: String,
    session_token: String,
    tls_enabled: bool,
    tls_fp: String,
}

impl ApiClient {
    #[allow(dead_code)]
    pub fn new(host: &str, port: u16, pin: &str) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .tcp_nodelay(true)
            .http1_only()
            .connect_timeout(Duration::from_secs(6))
            .build()
            .map_err(|e| format!("Failed to initialize HTTP client: {e}"))?;
        let trimmed_host = host.trim().trim_end_matches('/');
        let base_url = if trimmed_host.starts_with("http://") || trimmed_host.starts_with("https://") {
            trimmed_host.to_string()
        } else {
            format!("http://{trimmed_host}:{port}")
        };
        let stream_base_url = base_url.replacen("https://", "http://", 1);
        Ok(Self {
            http,
            base_url,
            stream_base_url,
            pin: pin.trim().to_string(),
            session_id: String::new(),
            session_token: String::new(),
            tls_enabled: false,
            tls_fp: String::new(),
        })
    }

    /// Negotiates an X-Share v2 session (ephemeral X25519 ECDH + HKDF-SHA256 + ChaCha20-Poly1305
    /// + certificate-pinned TLS 1.3), falling back cleanly to plain HTTP for older v1 peers.
    pub async fn connect_secure(
        host: &str,
        port: u16,
        client_name: &str,
        expected_tls_fp: &str,
    ) -> Result<(Self, Option<String>, Option<String>), String> {
        let trimmed_host = host
            .trim()
            .trim_end_matches('/')
            .trim_start_matches("http://")
            .trim_start_matches("https://");
        let plain_base = format!("http://{trimmed_host}:{port}");
        let bootstrap = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|e| format!("Failed to initialize HTTP client: {e}"))?;

        let mut peer_device: Option<String> = None;
        let mut peer_platform: Option<String> = None;
        let mut server_tls_fp = String::new();
        let mut server_has_tls = false;

        if let Ok(resp) = bootstrap.get(format!("{plain_base}/health")).send().await {
            if resp.status().is_success() {
                if let Ok(info) = resp.json::<serde_json::Value>().await {
                    peer_device = info
                        .get("device")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string);
                    peer_platform = info
                        .get("platform")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.to_ascii_lowercase());
                    server_has_tls = info.get("tls").and_then(|v| v.as_bool()).unwrap_or(false);
                    server_tls_fp = info
                        .get("tls_fp")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                }
            }
        }

        let expected_fp = expected_tls_fp.trim().to_ascii_lowercase();
        if !expected_fp.is_empty() && !server_tls_fp.is_empty() {
            let len = expected_fp.len().min(server_tls_fp.len());
            if len < 16 || !ct_eq_str(&expected_fp[..len], &server_tls_fp[..len]) {
                return Err(
                    "TLS fingerprint mismatch between discovery beacon and host — connection refused."
                        .into(),
                );
            }
        }

        if server_has_tls && !server_tls_fp.is_empty() {
            let session_id = generate_session_id();
            let kx = EphemeralKeyExchange::generate()?;
            let init = HandshakeInit {
                session_id: session_id.clone(),
                client_name: client_name.to_string(),
                platform: std::env::consts::OS.to_string(),
                client_pub_x25519_hex: kx.public_hex.clone(),
                protocol: PROTOCOL_VERSION,
            };
            let hs_resp = bootstrap
                .post(format!("{plain_base}/api/handshake"))
                .json(&init)
                .send()
                .await
                .map_err(|e| format!("Security handshake failed: {e}"))?;
            if !hs_resp.status().is_success() {
                return Err(parse_api_error(hs_resp).await);
            }
            let ack = hs_resp
                .json::<HandshakeAck>()
                .await
                .map_err(|e| format!("Invalid handshake response: {e}"))?;

            let ack_fp = ack.tls_fp.trim().to_ascii_lowercase();
            if !ct_eq_str(&server_tls_fp, &ack_fp) {
                return Err(
                    "Host TLS fingerprint changed during handshake — connection aborted.".into(),
                );
            }
            let (aead_key, derived_tok) = kx.derive_keys(&ack.server_pub_x25519_hex, &session_id)?;
            let creds = open_credentials(&aead_key, &session_id, &ack.encrypted_session)?;
            if !ct_eq_str(&creds.pairing_token, derived_tok.as_str()) {
                return Err("Pairing token verification failed.".into());
            }

            let tls_cfg = build_pinned_tls_client_config(&ack_fp)?;
            let tls_client = reqwest::Client::builder()
                .use_preconfigured_tls((*tls_cfg).clone())
                .tcp_nodelay(true)
                .http1_only()
                .connect_timeout(Duration::from_secs(6))
                .build()
                .map_err(|e| format!("Failed to build pinned TLS client: {e}"))?;

            let client = Self {
                http: tls_client,
                base_url: format!("https://{trimmed_host}:{port}"),
                stream_base_url: plain_base,
                pin: String::new(),
                session_id,
                session_token: creds.pairing_token,
                tls_enabled: true,
                tls_fp: ack_fp,
            };
            if peer_device.is_none() && !ack.server_name.trim().is_empty() {
                peer_device = Some(ack.server_name);
            }
            if peer_platform.is_none() && !ack.platform.trim().is_empty() {
                peer_platform = Some(ack.platform.to_ascii_lowercase());
            }
            return Ok((client, peer_device, peer_platform));
        }

        // Fallback for legacy v1 X-Share / Beamshare servers without TLS.
        let legacy = Self::new(trimmed_host, port, "")?;
        Ok((legacy, peer_device, peer_platform))
    }

    /// Waits for a newly-joined Wi-Fi Direct / hotspot host to respond on `/health`,
    /// then completes the pinned TLS 1.3 handshake.
    pub async fn wait_for_host_and_connect_secure(
        host: &str,
        port: u16,
        client_name: &str,
        expected_tls_fp: &str,
        timeout_secs: u64,
    ) -> Result<(Self, Option<String>, Option<String>), String> {
        let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(4));
        let health_url = format!("http://{}:{port}/health", host.trim());
        let probe = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(|e| format!("Failed to initialize probe client: {e}"))?;

        while Instant::now() < deadline {
            if let Ok(resp) = probe.get(&health_url).send().await {
                if resp.status().is_success() {
                    return Self::connect_secure(host, port, client_name, expected_tls_fp).await;
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Self::connect_secure(host, port, client_name, expected_tls_fp).await
    }

    pub fn is_tls(&self) -> bool {
        self.tls_enabled
    }

    pub fn security_badge(&self) -> String {
        if self.tls_enabled {
            let short_fp: String = self.tls_fp.chars().take(8).collect();
            format!("TLS 1.3 · SHA-256 ({short_fp})")
        } else {
            "Legacy LAN (No TLS)".to_string()
        }
    }

    fn auth_req(&self, mut rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if !self.session_token.is_empty() {
            rb = rb
                .header(SESSION_TOKEN_HEADER, &self.session_token)
                .header(SESSION_ID_HEADER, &self.session_id);
        }
        rb.header(AUTH_PIN_HEADER, &self.pin)
    }

    pub async fn list_files(&self, rel_path: &str) -> Result<Vec<FileEntry>, String> {
        let resp = self
            .auth_req(self.http.get(format!("{}/api/files", self.base_url)))
            .query(&[("path", rel_path)])
            .send()
            .await
            .map_err(|e| format!("Connection error: {e}"))?;

        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }
        resp.json::<Vec<FileEntry>>()
            .await
            .map_err(|e| format!("Invalid directory response: {e}"))
    }

    pub async fn get_stream_token(&self) -> Result<String, String> {
        let resp = self
            .auth_req(self.http.get(format!("{}/api/stream-token", self.base_url)))
            .send()
            .await
            .map_err(|e| format!("Stream session error: {e}"))?;
        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid stream token response: {e}"))?;
        body.get("token")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "Server returned empty stream token".to_string())
    }

    pub fn build_stream_url(&self, rel_path: &str, token: &str) -> Result<String, String> {
        // External video/image players don't trust ephemeral self-signed certs; the stream token
        // authorizes zero-copy HTTP Range playback directly from the server's same port.
        let endpoint = format!("{}/api/download", self.stream_base_url);
        let url = reqwest::Url::parse_with_params(&endpoint, &[("path", rel_path), ("token", token)])
            .map_err(|e| format!("Failed building stream URL: {e}"))?;
        Ok(url.to_string())
    }

    pub async fn verify_file_hash(&self, rel_path: &str) -> Result<FileHashResponse, String> {
        let resp = self
            .auth_req(self.http.get(format!("{}/api/file-hash", self.base_url)))
            .query(&[("path", rel_path)])
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| format!("Integrity check error: {e}"))?;
        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }
        resp.json::<FileHashResponse>()
            .await
            .map_err(|e| format!("Invalid file hash response: {e}"))
    }

    pub async fn ping(&self) -> Result<String, String> {
        let resp = self
            .auth_req(self.http.get(format!("{}/api/ping", self.base_url)))
            .timeout(Duration::from_millis(2500))
            .send()
            .await
            .map_err(|e| format!("Host unreachable: {e}"))?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err("UNAUTHORIZED".to_string());
        }
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid ping response: {e}"))?;
        Ok(body
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string())
    }

    pub async fn report_activity(
        &self,
        action: &str,
        file_name: &str,
        size: u64,
        client_name: &str,
        detail: &str,
    ) {
        let payload = shared::ActivityLogRequest {
            action: action.to_string(),
            file_name: file_name.to_string(),
            size,
            client_name: client_name.to_string(),
            detail: detail.to_string(),
        };
        let _ = self
            .auth_req(self.http.post(format!("{}/api/activity", self.base_url)))
            .timeout(Duration::from_secs(3))
            .json(&payload)
            .send()
            .await;
    }

    pub async fn disconnect(&self) {
        let _ = self
            .auth_req(self.http.post(format!("{}/api/disconnect", self.base_url)))
            .send()
            .await;
    }

    /// Streams a remote file with live progress, cancellation, and post-transfer SHA-256 verification.
    /// Uses 4 parallel HTTP `Range` streams for files >= 8 MiB (with zero-waste fallback to a
    /// recycled-buffer single stream if the server does not return `206 Partial Content`).
    #[allow(clippy::too_many_arguments)]
    pub async fn download_file(
        &self,
        entry: &FileEntry,
        dest_dir: &Path,
        is_move: bool,
        dest_label: &str,
        file_index: usize,
        total_files: usize,
        cancel: Arc<AtomicBool>,
        progress: Arc<Mutex<Option<TransferProgress>>>,
        gen_slot: Arc<AtomicU64>,
        my_gen: u64,
    ) -> Result<PathBuf, String> {
        const PARALLEL_MIN_BYTES: u64 = 8 * 1024 * 1024;
        const PARALLEL_WORKERS: usize = 4;

        tokio::fs::create_dir_all(dest_dir)
            .await
            .map_err(|e| format!("Failed to create destination folder: {e}"))?;

        let safe_name = shared::sanitize_upload_filename(&entry.name)
            .map_err(|e| format!("Refused unsafe filename from server: {e}"))?;
        let dest = unique_local_path(dest_dir, &safe_name);

        let url = format!("{}/api/download", self.base_url);
        let probe_end = if entry.size >= PARALLEL_MIN_BYTES {
            let slice = (entry.size + PARALLEL_WORKERS as u64 - 1) / PARALLEL_WORKERS as u64;
            Some(slice.saturating_sub(1).min(entry.size - 1))
        } else {
            None
        };

        let mut req = self.auth_req(self.http.get(&url)).query(&[("path", entry.path.as_str())]);
        if let Some(end0) = probe_end {
            req = req.header(reqwest::header::RANGE, format!("bytes=0-{end0}"));
        }
        let resp0 = req
            .send()
            .await
            .map_err(|e| format!("Download failed: {e}"))?;

        if !resp0.status().is_success() {
            return Err(parse_api_error(resp0).await);
        }

        if let (Some(end0), StatusCode::PARTIAL_CONTENT) = (probe_end, resp0.status()) {
            let cr_total = resp0
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range_total);
            let actual_total = cr_total.unwrap_or(entry.size);
            if actual_total >= PARALLEL_MIN_BYTES && end0 + 1 < actual_total {
                return self
                    .download_parallel_ranges(
                        entry,
                        safe_name,
                        dest,
                        resp0,
                        end0,
                        actual_total,
                        PARALLEL_WORKERS,
                        is_move,
                        dest_label,
                        file_index,
                        total_files,
                        cancel,
                        progress,
                        gen_slot,
                        my_gen,
                    )
                    .await;
            }
        }

        self.download_single_response(
            entry,
            safe_name,
            dest,
            resp0,
            is_move,
            dest_label,
            file_index,
            total_files,
            cancel,
            progress,
            gen_slot,
            my_gen,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_single_response(
        &self,
        entry: &FileEntry,
        safe_name: String,
        dest: PathBuf,
        resp: reqwest::Response,
        is_move: bool,
        dest_label: &str,
        file_index: usize,
        total_files: usize,
        cancel: Arc<AtomicBool>,
        progress: Arc<Mutex<Option<TransferProgress>>>,
        gen_slot: Arc<AtomicU64>,
        my_gen: u64,
    ) -> Result<PathBuf, String> {
        const CHUNK_BYTES: usize = 1024 * 1024;
        const POOL_SLOTS: usize = 8;

        let total = resp.content_length().unwrap_or(entry.size);
        let raw_std_file = std::fs::File::create(&dest)
            .map_err(|e| format!("Failed to save file: {e}"))?;
        let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel::<(Vec<u8>, usize)>(POOL_SLOTS);
        let (free_tx, mut free_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(POOL_SLOTS);
        for _ in 0..POOL_SLOTS {
            let _ = free_tx.try_send(vec![0u8; CHUNK_BYTES]);
        }
        let writer_free_tx = free_tx.clone();
        drop(free_tx);
        let writer_cancel = cancel.clone();
        let writer_task = tokio::task::spawn_blocking(move || -> Result<String, String> {
            use std::io::Write;
            let mut writer = std::io::BufWriter::with_capacity(IO_BUF_SIZE, raw_std_file);
            let mut hasher = Sha256::new();
            while let Some((chunk, len)) = chunk_rx.blocking_recv() {
                if writer_cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".to_string());
                }
                hasher.update(&chunk[..len]);
                let write_res = writer.write_all(&chunk[..len]);
                let _ = writer_free_tx.try_send(chunk);
                write_res.map_err(|e| format!("Disk write error: {e}"))?;
            }
            writer
                .flush()
                .map_err(|e| format!("Disk flush error: {e}"))?;
            Ok(hex::encode(hasher.finalize()))
        });

        let mut stream = resp.bytes_stream();
        let started = Instant::now();
        let mut last_update = Instant::now();
        let mut received = 0u64;
        let mut bytes_since_check = 0u64;
        let mut cur_buf: Option<Vec<u8>> = None;
        let mut cur_len = 0usize;

        update_progress(
            &progress,
            &gen_slot,
            my_gen,
            TransferProgress {
                is_upload: false,
                is_move,
                dest_label: dest_label.to_string(),
                file_name: safe_name.clone(),
                file_index,
                total_files,
                bytes: 0,
                total_bytes: total,
                speed_bps: 0.0,
                eta_secs: None,
            },
        );

        let mut stream_err: Option<String> = None;
        'outer: while let Some(chunk_res) = stream.next().await {
            if cancel.load(Ordering::Relaxed) {
                stream_err = Some("Cancelled".to_string());
                break;
            }
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    stream_err = Some(format!("Download stream error: {e}"));
                    break;
                }
            };
            let mut slice = chunk.as_ref();
            while !slice.is_empty() {
                if cur_buf.is_none() {
                    match free_rx.recv().await {
                        Some(b) => {
                            cur_buf = Some(b);
                            cur_len = 0;
                        }
                        None => {
                            stream_err = Some(if cancel.load(Ordering::Relaxed) {
                                "Cancelled".to_string()
                            } else {
                                "Disk writer stopped unexpectedly.".to_string()
                            });
                            break 'outer;
                        }
                    }
                }
                let buf = cur_buf.as_mut().unwrap();
                let take = slice.len().min(buf.len() - cur_len);
                buf[cur_len..cur_len + take].copy_from_slice(&slice[..take]);
                cur_len += take;
                slice = &slice[take..];
                if cur_len >= buf.len() {
                    let full = cur_buf.take().unwrap();
                    let send_len = cur_len;
                    cur_len = 0;
                    if chunk_tx.send((full, send_len)).await.is_err() {
                        stream_err = Some(if cancel.load(Ordering::Relaxed) {
                            "Cancelled".to_string()
                        } else {
                            "Disk writer stopped unexpectedly.".to_string()
                        });
                        break 'outer;
                    }
                }
            }
            let n = chunk.len() as u64;
            received = received.saturating_add(n);
            bytes_since_check = bytes_since_check.saturating_add(n);
            if bytes_since_check >= PROGRESS_CHECK_BYTES || received >= total {
                bytes_since_check = 0;
                if last_update.elapsed().as_millis() >= 80 || received >= total {
                    let (speed_bps, eta_secs) = compute_speed_eta(received, total, started);
                    last_update = Instant::now();
                    update_progress(
                        &progress,
                        &gen_slot,
                        my_gen,
                        TransferProgress {
                            is_upload: false,
                            is_move,
                            dest_label: dest_label.to_string(),
                            file_name: safe_name.clone(),
                            file_index,
                            total_files,
                            bytes: received,
                            total_bytes: total,
                            speed_bps,
                            eta_secs,
                        },
                    );
                }
            }
        }
        if stream_err.is_none() {
            if let Some(tail) = cur_buf.take() {
                if cur_len > 0 && chunk_tx.send((tail, cur_len)).await.is_err() {
                    stream_err = Some("Disk writer stopped unexpectedly.".to_string());
                }
            }
        }
        drop(chunk_tx);
        drop(free_rx);
        let writer_res = writer_task
            .await
            .map_err(|e| format!("Disk worker failed: {e}"))?;
        if let Some(err) = stream_err {
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(err);
        }
        let local_sha = match writer_res {
            Ok(sha) => sha,
            Err(e) => {
                let _ = tokio::fs::remove_file(&dest).await;
                return Err(e);
            }
        };

        if self.tls_enabled && !cancel.load(Ordering::Relaxed) {
            if let Ok(remote) = self.verify_file_hash(&entry.path).await {
                if !ct_eq_str(&local_sha, &remote.sha256.trim().to_ascii_lowercase()) {
                    let _ = tokio::fs::remove_file(&dest).await;
                    return Err(format!(
                        "SHA-256 integrity mismatch for '{safe_name}' — incomplete file removed."
                    ));
                }
            }
        }
        Ok(dest)
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_parallel_ranges(
        &self,
        entry: &FileEntry,
        safe_name: String,
        dest: PathBuf,
        resp0: reqwest::Response,
        end0: u64,
        total: u64,
        workers: usize,
        is_move: bool,
        dest_label: &str,
        file_index: usize,
        total_files: usize,
        cancel: Arc<AtomicBool>,
        progress: Arc<Mutex<Option<TransferProgress>>>,
        gen_slot: Arc<AtomicU64>,
        my_gen: u64,
    ) -> Result<PathBuf, String> {
        const CHUNK_BYTES: usize = 1024 * 1024;
        const POOL_SLOTS: usize = 16;

        let raw_std_file = std::fs::File::create(&dest)
            .map_err(|e| format!("Failed to save file: {e}"))?;
        raw_std_file
            .set_len(total)
            .map_err(|e| format!("Failed pre-allocating file: {e}"))?;

        let (chunk_tx, mut chunk_rx) =
            tokio::sync::mpsc::channel::<(u64, Vec<u8>, usize)>(POOL_SLOTS);
        let (free_tx, free_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(POOL_SLOTS);
        for _ in 0..POOL_SLOTS {
            let _ = free_tx.try_send(vec![0u8; CHUNK_BYTES]);
        }
        let shared_free_rx = Arc::new(tokio::sync::Mutex::new(free_rx));
        let writer_free_tx = free_tx.clone();
        drop(free_tx);
        let writer_cancel = cancel.clone();
        let writer_task = tokio::task::spawn_blocking(move || -> Result<(), String> {
            use std::io::{Seek, SeekFrom, Write};
            let mut file = raw_std_file;
            let mut pos = u64::MAX;
            while let Some((offset, buf, len)) = chunk_rx.blocking_recv() {
                if writer_cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".to_string());
                }
                let res = (|| -> std::io::Result<()> {
                    if pos != offset {
                        file.seek(SeekFrom::Start(offset))?;
                    }
                    file.write_all(&buf[..len])?;
                    pos = offset.saturating_add(len as u64);
                    Ok(())
                })();
                let _ = writer_free_tx.try_send(buf);
                res.map_err(|e| format!("Disk write error: {e}"))?;
            }
            file.flush()
                .map_err(|e| format!("Disk flush error: {e}"))?;
            Ok(())
        });

        let started = Instant::now();
        let received = Arc::new(AtomicU64::new(0));
        let last_emit_ms = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        update_progress(
            &progress,
            &gen_slot,
            my_gen,
            TransferProgress {
                is_upload: false,
                is_move,
                dest_label: dest_label.to_string(),
                file_name: safe_name.clone(),
                file_index,
                total_files,
                bytes: 0,
                total_bytes: total,
                speed_bps: 0.0,
                eta_secs: None,
            },
        );

        let mut ranges: Vec<(u64, u64)> = vec![(0, end0)];
        let remaining_start = end0 + 1;
        let remaining_bytes = total - remaining_start;
        let extra = workers.saturating_sub(1).max(1) as u64;
        let slice = (remaining_bytes + extra - 1) / extra;
        let mut cursor = remaining_start;
        while cursor < total {
            let end = (cursor.saturating_add(slice) - 1).min(total - 1);
            ranges.push((cursor, end));
            cursor = end + 1;
        }

        let mut join_set = tokio::task::JoinSet::new();
        let mut first_resp = Some(resp0);
        for (start, end) in ranges {
            let resp_opt = first_resp.take();
            let client = self.clone();
            let rel_path = entry.path.clone();
            let chunk_tx_c = chunk_tx.clone();
            let free_rx_c = shared_free_rx.clone();
            let cancel_c = cancel.clone();
            let failed_c = failed.clone();
            let received_c = received.clone();
            let last_emit_c = last_emit_ms.clone();
            let progress_c = progress.clone();
            let gen_slot_c = gen_slot.clone();
            let safe_name_c = safe_name.clone();
            let dest_label_c = dest_label.to_string();

            join_set.spawn(async move {
                let resp = match resp_opt {
                    Some(r) => r,
                    None => {
                        if cancel_c.load(Ordering::Relaxed) || failed_c.load(Ordering::Relaxed) {
                            return Err("Cancelled".to_string());
                        }
                        let r = client
                            .auth_req(client.http.get(format!("{}/api/download", client.base_url)))
                            .query(&[("path", rel_path.as_str())])
                            .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
                            .send()
                            .await
                            .map_err(|e| format!("Download failed: {e}"))?;
                        if r.status() != StatusCode::PARTIAL_CONTENT {
                            return Err(format!("Expected HTTP 206 for range {start}-{end}, got {}", r.status()));
                        }
                        r
                    }
                };

                let mut stream = resp.bytes_stream();
                let mut write_off = start;
                let expected_end = end.saturating_add(1);
                let mut cur_buf: Option<Vec<u8>> = None;
                let mut cur_len = 0usize;
                let mut bytes_since_check = 0u64;

                while let Some(chunk_res) = stream.next().await {
                    if cancel_c.load(Ordering::Relaxed) {
                        return Err("Cancelled".to_string());
                    }
                    if failed_c.load(Ordering::Relaxed) {
                        return Err("Parallel transfer aborted".to_string());
                    }
                    let chunk = chunk_res.map_err(|e| format!("Download stream error: {e}"))?;
                    let mut slice = chunk.as_ref();
                    while !slice.is_empty() {
                        if cur_buf.is_none() {
                            let next_buf = {
                                let mut rx = free_rx_c.lock().await;
                                rx.recv().await
                            };
                            match next_buf {
                                Some(b) => {
                                    cur_buf = Some(b);
                                    cur_len = 0;
                                }
                                None => return Err("Disk writer stopped unexpectedly.".to_string()),
                            }
                        }
                        let buf = cur_buf.as_mut().unwrap();
                        let take = slice.len().min(buf.len() - cur_len);
                        buf[cur_len..cur_len + take].copy_from_slice(&slice[..take]);
                        cur_len += take;
                        slice = &slice[take..];
                        if cur_len >= buf.len() {
                            let full = cur_buf.take().unwrap();
                            let send_len = cur_len;
                            cur_len = 0;
                            if chunk_tx_c.send((write_off, full, send_len)).await.is_err() {
                                return Err("Disk writer stopped unexpectedly.".to_string());
                            }
                            write_off = write_off.saturating_add(send_len as u64);
                        }
                    }

                    let n = chunk.len() as u64;
                    let total_rx = received_c.fetch_add(n, Ordering::Relaxed).saturating_add(n);
                    bytes_since_check = bytes_since_check.saturating_add(n);
                    if bytes_since_check >= PROGRESS_CHECK_BYTES || total_rx >= total {
                        bytes_since_check = 0;
                        let now_ms = started.elapsed().as_millis() as u64;
                        let prev = last_emit_c.load(Ordering::Relaxed);
                        if (now_ms.saturating_sub(prev) >= 80 || total_rx >= total)
                            && last_emit_c
                                .compare_exchange(prev, now_ms, Ordering::AcqRel, Ordering::Relaxed)
                                .is_ok()
                        {
                            let (speed_bps, eta_secs) = compute_speed_eta(total_rx, total, started);
                            update_progress(
                                &progress_c,
                                &gen_slot_c,
                                my_gen,
                                TransferProgress {
                                    is_upload: false,
                                    is_move,
                                    dest_label: dest_label_c.clone(),
                                    file_name: safe_name_c.clone(),
                                    file_index,
                                    total_files,
                                    bytes: total_rx.min(total),
                                    total_bytes: total,
                                    speed_bps,
                                    eta_secs,
                                },
                            );
                        }
                    }
                }

                if let Some(tail) = cur_buf.take() {
                    if cur_len > 0 {
                        if chunk_tx_c.send((write_off, tail, cur_len)).await.is_err() {
                            return Err("Disk writer stopped unexpectedly.".to_string());
                        }
                        write_off = write_off.saturating_add(cur_len as u64);
                    }
                }
                if write_off != expected_end {
                    return Err(format!(
                        "Short range transfer (got {write_off}, expected {expected_end})"
                    ));
                }
                Ok(())
            });
        }
        drop(chunk_tx);

        let mut first_err: Option<String> = None;
        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    failed.store(true, Ordering::Relaxed);
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                    join_set.abort_all();
                }
                Err(e) if !e.is_cancelled() => {
                    failed.store(true, Ordering::Relaxed);
                    if first_err.is_none() {
                        first_err = Some(format!("Download worker panicked: {e}"));
                    }
                    join_set.abort_all();
                }
                Err(_) => {}
            }
        }
        drop(shared_free_rx);
        let writer_res = writer_task
            .await
            .map_err(|e| format!("Disk worker failed: {e}"))?;
        if let Some(err) = first_err {
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(if cancel.load(Ordering::Relaxed) {
                "Cancelled".to_string()
            } else {
                err
            });
        }
        if let Err(e) = writer_res {
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(e);
        }

        if self.tls_enabled && !cancel.load(Ordering::Relaxed) {
            let dest_hash = dest.clone();
            let (local_res, remote_res) = tokio::join!(
                tokio::task::spawn_blocking(move || {
                    android_server::security::compute_file_sha256_streaming(&dest_hash)
                }),
                self.verify_file_hash(&entry.path),
            );
            if let (Ok(Ok((_sz, local_sha))), Ok(remote)) = (local_res, remote_res) {
                if !ct_eq_str(&local_sha, &remote.sha256.trim().to_ascii_lowercase()) {
                    let _ = tokio::fs::remove_file(&dest).await;
                    return Err(format!(
                        "SHA-256 integrity mismatch for '{safe_name}' — incomplete file removed."
                    ));
                }
            }
        }
        Ok(dest)
    }

    /// Streams a local file as a multipart upload with live speed/ETA, cancellation,
    /// and inline SHA-256 verification against the server's `X-File-Sha256` response header.
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_file(
        &self,
        target_dir_rel: &str,
        local_path: &Path,
        file_index: usize,
        total_files: usize,
        cancel: Arc<AtomicBool>,
        progress: Arc<Mutex<Option<TransferProgress>>>,
        gen_slot: Arc<AtomicU64>,
        my_gen: u64,
    ) -> Result<FileEntry, String> {
        let filename = local_path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| "Invalid local filename".to_string())?
            .to_string();

        let meta = tokio::fs::metadata(local_path)
            .await
            .map_err(|e| format!("Cannot read '{filename}': {e}"))?;
        if !meta.is_file() {
            return Err(format!("'{filename}' is not a regular file"));
        }

        let total = meta.len();
        let file = tokio::fs::File::open(local_path)
            .await
            .map_err(|e| format!("Cannot open '{filename}': {e}"))?;
        let started = Instant::now();
        update_progress(
            &progress,
            &gen_slot,
            my_gen,
            TransferProgress {
                is_upload: true,
                is_move: false,
                dest_label: target_dir_rel.to_string(),
                file_name: filename.clone(),
                file_index,
                total_files,
                bytes: 0,
                total_bytes: total,
                speed_bps: 0.0,
                eta_secs: None,
            },
        );

        let hasher = Arc::new(Mutex::new(Sha256::new()));
        let stream = CountingStream {
            inner: ReaderStream::with_capacity(file, IO_BUF_SIZE),
            sent: 0,
            bytes_since_check: 0,
            total,
            file_name: filename.clone(),
            file_index,
            total_files,
            started,
            last_update: started,
            cancel: cancel.clone(),
            progress,
            gen_slot,
            my_gen,
            hasher: hasher.clone(),
        };
        let body = reqwest::Body::wrap_stream(stream);
        let part = Part::stream_with_length(body, total).file_name(filename.clone());
        let form = Form::new().part("file", part);

        let resp = self
            .auth_req(self.http.post(format!("{}/api/upload", self.base_url)))
            .query(&[("path", target_dir_rel)])
            .multipart(form)
            .send()
            .await
            .map_err(|e| {
                if cancel.load(Ordering::Relaxed) {
                    "Cancelled".to_string()
                } else {
                    format!("Upload failed: {e}")
                }
            })?;

        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }
        let remote_sha = resp
            .headers()
            .get(FILE_SHA256_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_ascii_lowercase());
        if let Some(expected_sha) = remote_sha {
            if !expected_sha.is_empty() {
                let local_sha = hasher
                    .lock()
                    .ok()
                    .map(|h| hex::encode(h.clone().finalize()))
                    .unwrap_or_default();
                if !local_sha.is_empty() && !ct_eq_str(&local_sha, &expected_sha) {
                    return Err(format!(
                        "SHA-256 verification failed after uploading '{filename}'."
                    ));
                }
            }
        }
        let mut items = resp
            .json::<Vec<FileEntry>>()
            .await
            .map_err(|e| format!("Invalid upload response: {e}"))?;
        items
            .pop()
            .ok_or_else(|| "Server returned empty upload result".to_string())
    }

    pub async fn move_entry(&self, src: &str, dest_dir: &str) -> Result<FileEntry, String> {
        let resp = self
            .auth_req(self.http.post(format!("{}/api/move", self.base_url)))
            .json(&MoveCopyRequest {
                src: src.to_string(),
                dest_dir: dest_dir.to_string(),
            })
            .send()
            .await
            .map_err(|e| format!("Move failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }
        resp.json::<FileEntry>()
            .await
            .map_err(|e| format!("Invalid move response: {e}"))
    }

    pub async fn copy_entry(&self, src: &str, dest_dir: &str) -> Result<FileEntry, String> {
        let resp = self
            .auth_req(self.http.post(format!("{}/api/copy", self.base_url)))
            .json(&MoveCopyRequest {
                src: src.to_string(),
                dest_dir: dest_dir.to_string(),
            })
            .send()
            .await
            .map_err(|e| format!("Copy failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }
        resp.json::<FileEntry>()
            .await
            .map_err(|e| format!("Invalid copy response: {e}"))
    }

    pub async fn delete_entry(&self, rel_path: &str) -> Result<(), String> {
        let resp = self
            .auth_req(self.http.delete(format!("{}/api/delete", self.base_url)))
            .query(&[("path", rel_path)])
            .send()
            .await
            .map_err(|e| format!("Delete failed: {e}"))?;

        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }
        Ok(())
    }
}

fn parse_content_range_total(header_val: &str) -> Option<u64> {
    let (_, total_part) = header_val.trim().split_once('/')?;
    let total_str = total_part.trim();
    if total_str == "*" {
        return None;
    }
    total_str.parse::<u64>().ok()
}

fn unique_local_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(filename);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(filename);
    let ext = p.extension().and_then(|s| s.to_str());
    for n in 1..10_000 {
        let next_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({n}).{e}"),
            _ => format!("{stem} ({n})"),
        };
        let next = dir.join(next_name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}-copy"))
}

async fn parse_api_error(resp: reqwest::Response) -> String {
    let status = resp.status();
    if let Ok(err) = resp.json::<ApiErrorBody>().await {
        return err.message;
    }
    if status == StatusCode::UNAUTHORIZED {
        return "Session expired or rejected. Reconnect to the device.".to_string();
    }
    format!("Server returned HTTP {status}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_range_total() {
        assert_eq!(parse_content_range_total("bytes 0-1023/4096"), Some(4096));
        assert_eq!(parse_content_range_total("bytes 0-1023/*"), None);
        assert_eq!(parse_content_range_total("invalid"), None);
    }

    #[tokio::test]
    async fn tls_parallel_and_single_download_match_bytes() {
        let base = std::env::temp_dir().join(format!(
            "xshare_api_dl_test_{}_{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let root = base.join("srv");
        let dst = base.join("dst");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&dst).unwrap();

        // 12 MiB pseudo-random deterministic file (triggers 4-stream parallel Range) + 256 KiB file (single stream).
        let big_len = 12 * 1024 * 1024usize;
        let mut big_data = vec![0u8; big_len];
        for (i, b) in big_data.iter_mut().enumerate() {
            *b = ((i.wrapping_mul(31) ^ (i >> 7)) & 0xFF) as u8;
        }
        std::fs::write(root.join("big.bin"), &big_data).unwrap();
        let small_data = vec![0x5Au8; 256 * 1024];
        std::fs::write(root.join("small.bin"), &small_data).unwrap();

        // Pick a free ephemeral port cleanly.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        android_server::start_server(root.to_string_lossy().into_owned(), String::new(), port)
            .unwrap();
        let fp = android_server::current_tls_fingerprint();
        let (client, _, _) = ApiClient::connect_secure("127.0.0.1", port, "test-pc", &fp)
            .await
            .unwrap();
        assert!(client.is_tls());

        let files = client.list_files("").await.unwrap();
        let big_entry = files.iter().find(|f| f.name == "big.bin").unwrap().clone();
        let small_entry = files.iter().find(|f| f.name == "small.bin").unwrap().clone();

        let cancel = Arc::new(AtomicBool::new(false));
        let prog = Arc::new(Mutex::new(None));
        let gen_slot = Arc::new(AtomicU64::new(1));

        let t0 = Instant::now();
        let big_out = client
            .download_file(
                &big_entry,
                &dst,
                false,
                "dst",
                1,
                1,
                cancel.clone(),
                prog.clone(),
                gen_slot.clone(),
                1,
            )
            .await
            .unwrap();
        let dl_secs = t0.elapsed().as_secs_f64();
        let got_big = std::fs::read(&big_out).unwrap();
        assert_eq!(got_big.len(), big_data.len());
        assert_eq!(got_big, big_data);

        let small_out = client
            .download_file(
                &small_entry,
                &dst,
                false,
                "dst",
                1,
                1,
                cancel.clone(),
                prog.clone(),
                gen_slot.clone(),
                1,
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(&small_out).unwrap(), small_data);

        let up_res = client
            .upload_file("", &big_out, 1, 1, cancel, prog, gen_slot, 1)
            .await
            .unwrap();
        assert_eq!(up_res.size, big_len as u64);
        eprintln!(
            "TLS parallel 12 MiB download loopback: {:.1} MB/s ({:.3}s)",
            (big_len as f64 / (1024.0 * 1024.0)) / dl_secs.max(0.0001),
            dl_secs
        );

        android_server::stop_server();
        let _ = std::fs::remove_dir_all(&base);
    }
}
