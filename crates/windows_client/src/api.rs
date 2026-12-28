use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use reqwest::StatusCode;
use shared::{ApiErrorBody, FileEntry, AUTH_PIN_HEADER};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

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

    /// Streams a file directly from the phone to `~/Downloads/BeamshareExplorer/<filename>`.
    pub async fn download_file(&self, entry: &FileEntry) -> Result<PathBuf, String> {
        let dl_root = dirs::download_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("BeamshareExplorer");
        tokio::fs::create_dir_all(&dl_root)
            .await
            .map_err(|e| format!("Failed to create download folder: {e}"))?;

        let safe_name = shared::sanitize_upload_filename(&entry.name)
            .map_err(|e| format!("Refused unsafe filename from server: {e}"))?;
        let dest = dl_root.join(&safe_name);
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

        let mut file = tokio::fs::File::create(&dest)
            .await
            .map_err(|e| format!("Failed to save file: {e}"))?;
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&dest).await;
                    return Err(format!("Download stream error: {e}"));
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
            return Err(format!("Disk flush error: {e}"));
        }
        Ok(dest)
    }

    /// Streams a local file as a multipart upload directly from disk without buffering in RAM.
    pub async fn upload_file(&self, target_dir_rel: &str, local_path: &Path) -> Result<FileEntry, String> {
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

        let file = tokio::fs::File::open(local_path)
            .await
            .map_err(|e| format!("Cannot open '{filename}': {e}"))?;
        let stream = ReaderStream::with_capacity(file, 1024 * 1024);
        let body = reqwest::Body::wrap_stream(stream);
        let part = Part::stream_with_length(body, meta.len()).file_name(filename.clone());
        let form = Form::new().part("file", part);

        let resp = self
            .http
            .post(format!("{}/api/upload", self.base_url))
            .query(&[("path", target_dir_rel)])
            .header(AUTH_PIN_HEADER, &self.pin)
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("Upload failed: {e}"))?;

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

async fn parse_api_error(resp: reqwest::Response) -> String {
    let status = resp.status();
    if let Ok(err) = resp.json::<ApiErrorBody>().await {
        return err.message;
    }
    if status == StatusCode::UNAUTHORIZED {
        return "Invalid PIN. Check the 6-digit PIN shown on your phone.".to_string();
    }
    format!("Server returned HTTP {status}")
}
