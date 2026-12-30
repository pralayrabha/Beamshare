use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use reqwest::StatusCode;
use shared::{ApiErrorBody, FileEntry, MoveCopyRequest, AUTH_PIN_HEADER};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio_util::io::ReaderStream;

const IO_BUF_SIZE: usize = 4 * 1024 * 1024;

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
}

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
            self.sent = self.sent.saturating_add(chunk.len() as u64);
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
        res
    }
}

#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    pub base_url: String,
    pin: String,
}

impl ApiClient {
    pub fn new(host: &str, port: u16, pin: &str) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .build()
            .map_err(|e| format!("Failed to initialize HTTP client: {e}"))?;
        let trimmed_host = host.trim().trim_end_matches('/');
        let base_url = if trimmed_host.starts_with("http://") || trimmed_host.starts_with("https://") {
            trimmed_host.to_string()
        } else {
            format!("http://{trimmed_host}:{port}")
        };
        Ok(Self {
            http,
            base_url,
            pin: pin.trim().to_string(),
        })
    }

    pub async fn list_files(&self, rel_path: &str) -> Result<Vec<FileEntry>, String> {
        let resp = self
            .http
            .get(format!("{}/api/files", self.base_url))
            .query(&[("path", rel_path)])
            .header(AUTH_PIN_HEADER, &self.pin)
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
            .http
            .get(format!("{}/api/stream-token", self.base_url))
            .header(AUTH_PIN_HEADER, &self.pin)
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
        let endpoint = format!("{}/api/download", self.base_url);
        let url = reqwest::Url::parse_with_params(&endpoint, &[("path", rel_path), ("token", token)])
            .map_err(|e| format!("Failed building stream URL: {e}"))?;
        Ok(url.to_string())
    }

    pub async fn ping(&self) -> Result<String, String> {
        let resp = self
            .http
            .get(format!("{}/api/ping", self.base_url))
            .header(AUTH_PIN_HEADER, &self.pin)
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
            .http
            .post(format!("{}/api/activity", self.base_url))
            .header(AUTH_PIN_HEADER, &self.pin)
            .timeout(Duration::from_secs(3))
            .json(&payload)
            .send()
            .await;
    }

    pub async fn disconnect(&self) {
        let _ = self
            .http
            .post(format!("{}/api/disconnect", self.base_url))
            .header(AUTH_PIN_HEADER, &self.pin)
            .send()
            .await;
    }

    /// Streams a remote file with live progress & cancellation into `dest_dir` (for Download or Move-to-This-Device).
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
        tokio::fs::create_dir_all(dest_dir)
            .await
            .map_err(|e| format!("Failed to create destination folder: {e}"))?;

        let safe_name = shared::sanitize_upload_filename(&entry.name)
            .map_err(|e| format!("Refused unsafe filename from server: {e}"))?;
        let dest = unique_local_path(dest_dir, &safe_name);
        let resp = self
            .http
            .get(format!("{}/api/download", self.base_url))
            .query(&[("path", entry.path.as_str())])
            .header(AUTH_PIN_HEADER, &self.pin)
            .send()
            .await
            .map_err(|e| format!("Download failed: {e}"))?;

        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }

        let total = resp.content_length().unwrap_or(entry.size);
        let raw_file = tokio::fs::File::create(&dest)
            .await
            .map_err(|e| format!("Failed to save file: {e}"))?;
        let mut writer = BufWriter::with_capacity(IO_BUF_SIZE, raw_file);
        let mut stream = resp.bytes_stream();
        let started = Instant::now();
        let mut last_update = Instant::now();
        let mut received = 0u64;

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

        while let Some(chunk_res) = stream.next().await {
            if cancel.load(Ordering::Relaxed) {
                drop(writer);
                let _ = tokio::fs::remove_file(&dest).await;
                return Err("Cancelled".to_string());
            }
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    drop(writer);
                    let _ = tokio::fs::remove_file(&dest).await;
                    return Err(format!("Download stream error: {e}"));
                }
            };
            if let Err(e) = writer.write_all(&chunk).await {
                drop(writer);
                let _ = tokio::fs::remove_file(&dest).await;
                return Err(format!("Disk write error: {e}"));
            }
            received = received.saturating_add(chunk.len() as u64);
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
        if let Err(e) = writer.flush().await {
            drop(writer);
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(format!("Disk flush error: {e}"));
        }
        Ok(dest)
    }

    /// Streams a local file as a multipart upload with live speed/ETA progress and cancellation.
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

        let stream = CountingStream {
            inner: ReaderStream::with_capacity(file, IO_BUF_SIZE),
            sent: 0,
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
        };
        let body = reqwest::Body::wrap_stream(stream);
        let part = Part::stream_with_length(body, total).file_name(filename.clone());
        let form = Form::new().part("file", part);

        let resp = self
            .http
            .post(format!("{}/api/upload", self.base_url))
            .query(&[("path", target_dir_rel)])
            .header(AUTH_PIN_HEADER, &self.pin)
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
            .http
            .post(format!("{}/api/move", self.base_url))
            .header(AUTH_PIN_HEADER, &self.pin)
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
            .http
            .post(format!("{}/api/copy", self.base_url))
            .header(AUTH_PIN_HEADER, &self.pin)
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
            .http
            .delete(format!("{}/api/delete", self.base_url))
            .query(&[("path", rel_path)])
            .header(AUTH_PIN_HEADER, &self.pin)
            .send()
            .await
            .map_err(|e| format!("Delete failed: {e}"))?;

        if !resp.status().is_success() {
            return Err(parse_api_error(resp).await);
        }
        Ok(())
    }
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
        return "Invalid PIN. Check the 6-digit PIN shown on the host device.".to_string();
    }
    format!("Server returned HTTP {status}")
}
