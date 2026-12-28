use std::collections::{BTreeSet, HashMap};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{broadcast, RwLock};
use uuid::Uuid;

use crate::config::MAX_CHUNK_SIZE;
use crate::path_safe::{path_to_slash_string, resolve_collision_path, safe_join_inside_root, sanitize_relative_path};
use crate::BeamDropError;

const INCOMING_DIR_NAME: &str = ".beamdrop-incoming";
const OUTBOX_DIR_NAME: &str = ".beamdrop-outbox";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransferPurpose {
    #[default]
    Receive,
    Share,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    PendingApproval,
    Active,
    Paused,
    Completed,
    Failed,
    Cancelled,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitFileRequest {
    pub id: Option<String>,
    pub rel_path: String,
    pub size: u64,
    pub last_modified: Option<u64>,
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileTransferState {
    pub file_id: String,
    pub rel_path: String,
    pub size: u64,
    pub chunk_size: usize,
    pub total_chunks: u64,
    pub received_chunks: BTreeSet<u64>,
    pub bytes_received: u64,
    pub expected_sha256: Option<String>,
    pub verified_sha256: Option<String>,
    pub sha256_verified: bool,
    pub resumed_from_bytes: u64,
    pub status: TransferStatus,
    pub error: Option<String>,
    pub saved_path: Option<String>,
    #[serde(skip)]
    pub resume_key: String,
    #[serde(skip)]
    pub part_path: PathBuf,
    #[serde(skip)]
    pub state_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferRecord {
    pub transfer_id: String,
    pub direction: TransferDirection,
    #[serde(default)]
    pub purpose: TransferPurpose,
    pub peer_name: String,
    pub peer_ip: String,
    pub transport: String,
    pub status: TransferStatus,
    pub total_bytes: u64,
    pub bytes_transferred: u64,
    pub resumed_bytes: u64,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub speed_bps: f64,
    pub error: Option<String>,
    pub files: Vec<FileTransferState>,
    #[serde(skip)]
    pub owner_token: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InitTransferResponse {
    pub transfer_id: String,
    pub status: TransferStatus,
    pub chunk_size: usize,
    pub files: Vec<InitFileResponse>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InitFileResponse {
    pub file_id: String,
    pub rel_path: String,
    pub size: u64,
    pub chunk_size: usize,
    pub total_chunks: u64,
    pub received_chunks: Vec<u64>,
    pub bytes_received: u64,
    pub resumed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedPartState {
    rel_path: String,
    size: u64,
    chunk_size: usize,
    total_chunks: u64,
    expected_sha256: Option<String>,
    received_chunks: Vec<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedItem {
    pub id: String,
    pub name: String,
    pub rel_path: String,
    pub size: u64,
    pub sha256: Option<String>,
    #[serde(default)]
    pub download_count: u64,
    #[serde(skip)]
    pub disk_path: PathBuf,
    pub added_at_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TransferEvent {
    TransferUpdated { transfer: TransferRecord },
    PeersUpdated,
    PairingUpdated { paired_device_count: usize },
    SharedUpdated,
    PinAlert { message: String },
}

struct TransferInner {
    receive_dir: PathBuf,
    chunk_size: usize,
    require_manual_approval: bool,
    transfers: HashMap<String, TransferRecord>,
    shared: HashMap<String, SharedItem>,
    order: Vec<String>,
}

/// Coordinates chunked transfers, persistent `.part` resume state, SHA-256 verification, and shared downloads.
pub struct TransferManager {
    inner: RwLock<TransferInner>,
    state_io_lock: tokio::sync::Mutex<()>,
    events_tx: broadcast::Sender<TransferEvent>,
}

impl TransferManager {
    pub fn new(receive_dir: PathBuf, chunk_size: usize, require_manual_approval: bool) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        let safe_chunk = chunk_size.clamp(64 * 1024, MAX_CHUNK_SIZE);
        Self {
            inner: RwLock::new(TransferInner {
                receive_dir,
                chunk_size: safe_chunk,
                require_manual_approval,
                transfers: HashMap::new(),
                shared: HashMap::new(),
                order: Vec::new(),
            }),
            state_io_lock: tokio::sync::Mutex::new(()),
            events_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TransferEvent> {
        self.events_tx.subscribe()
    }

    pub fn emit(&self, event: TransferEvent) {
        let _ = self.events_tx.send(event);
    }

    pub async fn receive_dir(&self) -> PathBuf {
        self.inner.read().await.receive_dir.clone()
    }

    pub async fn set_receive_dir(&self, dir: PathBuf) -> Result<(), BeamDropError> {
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| BeamDropError::Io(format!("create dir {:?}: {}", dir, e)))?;
        self.inner.write().await.receive_dir = dir;
        Ok(())
    }

    pub async fn require_manual_approval(&self) -> bool {
        self.inner.read().await.require_manual_approval
    }

    pub async fn set_require_manual_approval(&self, val: bool) {
        self.inner.write().await.require_manual_approval = val;
    }

    pub async fn chunk_size(&self) -> usize {
        self.inner.read().await.chunk_size
    }

    fn incoming_dir(receive_dir: &Path) -> PathBuf {
        receive_dir.join(INCOMING_DIR_NAME)
    }

    fn outbox_dir(receive_dir: &Path) -> PathBuf {
        receive_dir.join(OUTBOX_DIR_NAME)
    }

    /// Initialize (or resume) a multi-file/folder incoming transfer session.
    pub async fn init_incoming_transfer(
        &self,
        peer_name: String,
        peer_ip: String,
        transport: String,
        owner_token: Option<String>,
        requested_chunk_size: Option<usize>,
        force_active: bool,
        files_req: Vec<InitFileRequest>,
    ) -> Result<InitTransferResponse, BeamDropError> {
        self.init_incoming_transfer_with_purpose(
            peer_name,
            peer_ip,
            transport,
            owner_token,
            requested_chunk_size,
            force_active,
            TransferPurpose::Receive,
            files_req,
        )
        .await
    }

    /// Initialize (or resume) a transfer aimed either at `Receive` or host `Share` outbox.
    #[allow(clippy::too_many_arguments)]
    pub async fn init_incoming_transfer_with_purpose(
        &self,
        peer_name: String,
        peer_ip: String,
        transport: String,
        owner_token: Option<String>,
        requested_chunk_size: Option<usize>,
        force_active: bool,
        purpose: TransferPurpose,
        files_req: Vec<InitFileRequest>,
    ) -> Result<InitTransferResponse, BeamDropError> {
        if files_req.is_empty() {
            return Err(BeamDropError::BadRequest("transfer must include at least one file".into()));
        }
        if files_req.len() > 2000 {
            return Err(BeamDropError::BadRequest("too many files in one transfer (max 2000)".into()));
        }

        let (receive_dir, default_chunk, require_approval) = {
            let inner = self.inner.read().await;
            (inner.receive_dir.clone(), inner.chunk_size, inner.require_manual_approval)
        };

        let chunk_size = requested_chunk_size
            .unwrap_or(default_chunk)
            .clamp(64 * 1024, MAX_CHUNK_SIZE);

        let incoming_dir = Self::incoming_dir(&receive_dir);
        tokio::fs::create_dir_all(&incoming_dir)
            .await
            .map_err(|e| BeamDropError::Io(format!("create incoming dir: {}", e)))?;

        let mut file_states = Vec::with_capacity(files_req.len());
        let mut init_files = Vec::with_capacity(files_req.len());
        let mut total_bytes = 0u64;
        let mut already_bytes = 0u64;
        let mut seen_ids = BTreeSet::new();

        for (idx, req) in files_req.into_iter().enumerate() {
            let sanitized = sanitize_relative_path(&req.rel_path)?;
            let rel_slash = path_to_slash_string(&sanitized);
            let _ = safe_join_inside_root(&receive_dir, &sanitized)?;

            let normalized_sha = req
                .expected_sha256
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());
            if let Some(ref s) = normalized_sha {
                if s.len() != 64 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(BeamDropError::BadRequest(format!(
                        "invalid SHA-256 digest for '{}'",
                        rel_slash
                    )));
                }
            }

            let file_id = match req.id {
                Some(id) if !id.is_empty() && id.len() <= 64 && seen_ids.insert(id.clone()) => id,
                _ => {
                    let id = format!("f{}", idx);
                    seen_ids.insert(id.clone());
                    id
                }
            };

            let total_chunks = if req.size == 0 {
                0
            } else {
                req.size.div_ceil(chunk_size as u64)
            };

            let resume_key = compute_resume_key(
                &rel_slash,
                req.size,
                normalized_sha.as_deref(),
                req.last_modified,
            );
            let part_path = incoming_dir.join(format!("{}.part", resume_key));
            let state_path = incoming_dir.join(format!("{}.json", resume_key));

            // Attempt to load persisted partial progress for true cross-retry resume.
            let mut received_chunks = BTreeSet::new();
            if part_path.exists() && state_path.exists() {
                if let Ok(raw) = tokio::fs::read_to_string(&state_path).await {
                    if let Ok(saved) = serde_json::from_str::<PersistedPartState>(&raw) {
                        if saved.rel_path == rel_slash
                            && saved.size == req.size
                            && saved.chunk_size == chunk_size
                            && saved.total_chunks == total_chunks
                            && saved.expected_sha256 == normalized_sha
                        {
                            if let Ok(meta) = tokio::fs::metadata(&part_path).await {
                                for c in saved.received_chunks {
                                    if c < total_chunks {
                                        let expected_end =
                                            ((c + 1) * chunk_size as u64).min(req.size);
                                        if meta.len() >= expected_end {
                                            received_chunks.insert(c);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let bytes_received = sum_received_bytes(&received_chunks, chunk_size as u64, req.size);
            total_bytes = total_bytes.saturating_add(req.size);
            already_bytes = already_bytes.saturating_add(bytes_received);

            let resumed = bytes_received > 0;
            init_files.push(InitFileResponse {
                file_id: file_id.clone(),
                rel_path: rel_slash.clone(),
                size: req.size,
                chunk_size,
                total_chunks,
                received_chunks: received_chunks.iter().copied().collect(),
                bytes_received,
                resumed,
            });

            file_states.push(FileTransferState {
                file_id,
                rel_path: rel_slash,
                size: req.size,
                chunk_size,
                total_chunks,
                received_chunks,
                bytes_received,
                expected_sha256: normalized_sha,
                verified_sha256: None,
                sha256_verified: false,
                resumed_from_bytes: bytes_received,
                status: TransferStatus::Active,
                error: None,
                saved_path: None,
                resume_key,
                part_path,
                state_path,
            });
        }

        let transfer_id = Uuid::new_v4().to_string();
        let now = now_ms();
        let status = if require_approval && !force_active && purpose != TransferPurpose::Share {
            TransferStatus::PendingApproval
        } else {
            TransferStatus::Active
        };

        let record = TransferRecord {
            transfer_id: transfer_id.clone(),
            direction: if purpose == TransferPurpose::Share {
                TransferDirection::Outgoing
            } else {
                TransferDirection::Incoming
            },
            purpose,
            peer_name,
            peer_ip,
            transport,
            status: status.clone(),
            total_bytes,
            bytes_transferred: already_bytes,
            resumed_bytes: already_bytes,
            created_at_ms: now,
            updated_at_ms: now,
            speed_bps: 0.0,
            error: None,
            files: file_states,
            owner_token,
        };

        {
            let mut inner = self.inner.write().await;
            inner.order.insert(0, transfer_id.clone());
            inner.transfers.insert(transfer_id.clone(), record.clone());
            // Keep history tidy (max 100 records).
            while inner.order.len() > 100 {
                if let Some(old_id) = inner.order.pop() {
                    if let Some(old) = inner.transfers.get(&old_id) {
                        if matches!(
                            old.status,
                            TransferStatus::Completed | TransferStatus::Failed | TransferStatus::Cancelled | TransferStatus::Rejected
                        ) {
                            inner.transfers.remove(&old_id);
                        } else {
                            inner.order.push(old_id);
                            break;
                        }
                    }
                }
            }
        }

        self.emit(TransferEvent::TransferUpdated { transfer: record });

        Ok(InitTransferResponse {
            transfer_id,
            status,
            chunk_size,
            files: init_files,
        })
    }

    /// Record an outgoing encrypted peer transfer so it shows live in the host UI.
    pub async fn create_outgoing_record(
        &self,
        peer_name: String,
        peer_ip: String,
        files: Vec<(String, u64)>,
    ) -> String {
        let transfer_id = Uuid::new_v4().to_string();
        let now = now_ms();
        let mut total_bytes = 0u64;
        let file_states = files
            .into_iter()
            .enumerate()
            .map(|(idx, (rel_path, size))| {
                total_bytes = total_bytes.saturating_add(size);
                FileTransferState {
                    file_id: format!("o{}", idx),
                    rel_path,
                    size,
                    chunk_size: 1024 * 1024,
                    total_chunks: if size == 0 { 0 } else { size.div_ceil(1024 * 1024) },
                    received_chunks: BTreeSet::new(),
                    bytes_received: 0,
                    expected_sha256: None,
                    verified_sha256: None,
                    sha256_verified: false,
                    resumed_from_bytes: 0,
                    status: TransferStatus::Active,
                    error: None,
                    saved_path: None,
                    resume_key: String::new(),
                    part_path: PathBuf::new(),
                    state_path: PathBuf::new(),
                }
            })
            .collect();

        let record = TransferRecord {
            transfer_id: transfer_id.clone(),
            direction: TransferDirection::Outgoing,
            purpose: TransferPurpose::Receive,
            peer_name,
            peer_ip,
            transport: "e2e-x25519-chacha20poly1305".to_string(),
            status: TransferStatus::Active,
            total_bytes,
            bytes_transferred: 0,
            resumed_bytes: 0,
            created_at_ms: now,
            updated_at_ms: now,
            speed_bps: 0.0,
            error: None,
            files: file_states,
            owner_token: None,
        };

        let mut inner = self.inner.write().await;
        inner.order.insert(0, transfer_id.clone());
        inner.transfers.insert(transfer_id.clone(), record.clone());
        drop(inner);
        self.emit(TransferEvent::TransferUpdated { transfer: record });
        transfer_id
    }

    pub async fn update_outgoing_progress(
        &self,
        transfer_id: &str,
        bytes_transferred: u64,
        speed_bps: f64,
        status: TransferStatus,
        error: Option<String>,
        verified: bool,
    ) {
        let updated = {
            let mut inner = self.inner.write().await;
            let Some(rec) = inner.transfers.get_mut(transfer_id) else {
                return;
            };
            rec.bytes_transferred = bytes_transferred.min(rec.total_bytes);
            rec.speed_bps = speed_bps;
            rec.status = status.clone();
            rec.updated_at_ms = now_ms();
            if error.is_some() {
                rec.error = error;
            }
            if status == TransferStatus::Completed {
                for f in &mut rec.files {
                    f.bytes_received = f.size;
                    f.status = TransferStatus::Completed;
                    f.sha256_verified = verified;
                }
            }
            rec.clone()
        };
        self.emit(TransferEvent::TransferUpdated { transfer: updated });
    }

    /// Write a single verified chunk at its exact offset inside the `.part` file.
    pub async fn write_chunk(
        &self,
        transfer_id: &str,
        file_id: &str,
        chunk_index: u64,
        data: &[u8],
        expected_chunk_sha256: Option<&str>,
    ) -> Result<(u64, bool), BeamDropError> {
        let (part_path, state_path, rel_path, file_size, chunk_size, total_chunks, expected_sha, prev_chunks) = {
            let inner = self.inner.read().await;
            let rec = inner
                .transfers
                .get(transfer_id)
                .ok_or_else(|| BeamDropError::NotFound("transfer not found".into()))?;
            match rec.status {
                TransferStatus::PendingApproval => {
                    return Err(BeamDropError::Auth("waiting for receiver approval".into()));
                }
                TransferStatus::Paused => {
                    return Err(BeamDropError::Cancelled("transfer is paused".into()));
                }
                TransferStatus::Cancelled | TransferStatus::Rejected => {
                    return Err(BeamDropError::Cancelled("transfer cancelled or rejected".into()));
                }
                TransferStatus::Completed => {
                    return Ok((rec.bytes_transferred, true));
                }
                TransferStatus::Failed => {
                    return Err(BeamDropError::BadRequest("transfer has failed".into()));
                }
                TransferStatus::Active => {}
            }
            let file = rec
                .files
                .iter()
                .find(|f| f.file_id == file_id)
                .ok_or_else(|| BeamDropError::NotFound("file not found in transfer".into()))?;
            if chunk_index >= file.total_chunks {
                return Err(BeamDropError::BadRequest("chunk index out of bounds".into()));
            }
            let offset = chunk_index * file.chunk_size as u64;
            let expected_len = (file.size.saturating_sub(offset)).min(file.chunk_size as u64);
            if data.len() as u64 != expected_len {
                return Err(BeamDropError::BadRequest(format!(
                    "chunk {} length mismatch: expected {}, got {}",
                    chunk_index,
                    expected_len,
                    data.len()
                )));
            }
            if let Some(exp) = expected_chunk_sha256.filter(|s| !s.is_empty()) {
                let actual = hex::encode(Sha256::digest(data));
                if !actual.eq_ignore_ascii_case(exp.trim()) {
                    return Err(BeamDropError::ChecksumMismatch {
                        expected: exp.trim().to_ascii_lowercase(),
                        actual,
                    });
                }
            }
            (
                file.part_path.clone(),
                file.state_path.clone(),
                file.rel_path.clone(),
                file.size,
                file.chunk_size,
                file.total_chunks,
                file.expected_sha256.clone(),
                file.received_chunks.clone(),
            )
        };

        let offset = chunk_index * chunk_size as u64;
        if let Some(parent) = part_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| BeamDropError::Io(e.to_string()))?;
        }

        let mut fh = tokio::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&part_path)
            .await
            .map_err(|e| BeamDropError::Io(format!("open part file: {}", e)))?;

        fh.seek(SeekFrom::Start(offset))
            .await
            .map_err(|e| BeamDropError::Io(format!("seek part file: {}", e)))?;
        fh.write_all(data)
            .await
            .map_err(|e| BeamDropError::Io(format!("write chunk: {}", e)))?;
        fh.flush()
            .await
            .map_err(|e| BeamDropError::Io(format!("flush chunk: {}", e)))?;

        let _io_guard = self.state_io_lock.lock().await;
        let updated_chunks = {
            let mut inner = self.inner.write().await;
            let rec = inner
                .transfers
                .get_mut(transfer_id)
                .ok_or_else(|| BeamDropError::NotFound("transfer not found".into()))?;
            let file = rec
                .files
                .iter_mut()
                .find(|f| f.file_id == file_id)
                .ok_or_else(|| BeamDropError::NotFound("file not found".into()))?;
            file.received_chunks.insert(chunk_index);
            file.received_chunks.clone()
        };
        let _ = prev_chunks;
        persist_part_state(
            &state_path,
            &PersistedPartState {
                rel_path,
                size: file_size,
                chunk_size,
                total_chunks,
                expected_sha256: expected_sha,
                received_chunks: updated_chunks.iter().copied().collect(),
            },
        )
        .await?;
        drop(_io_guard);

        let (snapshot, file_bytes, all_done) = {
            let mut inner = self.inner.write().await;
            let rec = inner
                .transfers
                .get_mut(transfer_id)
                .ok_or_else(|| BeamDropError::NotFound("transfer not found".into()))?;
            let now = now_ms();
            let prev_total = rec.bytes_transferred;
            let prev_time = rec.updated_at_ms;

            let file = rec
                .files
                .iter_mut()
                .find(|f| f.file_id == file_id)
                .ok_or_else(|| BeamDropError::NotFound("file not found".into()))?;
            file.received_chunks.insert(chunk_index);
            file.bytes_received = sum_received_bytes(
                &file.received_chunks,
                file.chunk_size as u64,
                file.size,
            );
            let f_bytes = file.bytes_received;
            let f_done = file.received_chunks.len() as u64 == file.total_chunks;

            let total_now: u64 = rec.files.iter().map(|f| f.bytes_received).sum();
            let elapsed_s = (now.saturating_sub(rec.created_at_ms).max(1)) as f64 / 1000.0;
            let session_bytes = total_now.saturating_sub(rec.resumed_bytes);
            if now.saturating_sub(prev_time) >= 80 || f_done {
                let delta_b = total_now.saturating_sub(prev_total) as f64;
                let delta_s = (now.saturating_sub(prev_time).max(1)) as f64 / 1000.0;
                let inst = delta_b / delta_s;
                let avg = session_bytes as f64 / elapsed_s;
                rec.speed_bps = if rec.speed_bps == 0.0 {
                    avg
                } else {
                    rec.speed_bps * 0.65 + inst * 0.35
                };
            }
            rec.bytes_transferred = total_now;
            rec.updated_at_ms = now;
            (rec.clone(), f_bytes, f_done)
        };

        self.emit(TransferEvent::TransferUpdated { transfer: snapshot });
        Ok((file_bytes, all_done))
    }

    /// Finalize a file: verify all chunks exist, stream SHA-256 verification, and atomically rename.
    pub async fn finalize_file(
        &self,
        transfer_id: &str,
        file_id: &str,
        expected_sha256_override: Option<&str>,
    ) -> Result<FileTransferState, BeamDropError> {
        let (receive_dir, purpose, rel_path, file_size, total_chunks, received_count, part_path, state_path, expected_sha) = {
            let inner = self.inner.read().await;
            let rec = inner
                .transfers
                .get(transfer_id)
                .ok_or_else(|| BeamDropError::NotFound("transfer not found".into()))?;
            let file = rec
                .files
                .iter()
                .find(|f| f.file_id == file_id)
                .ok_or_else(|| BeamDropError::NotFound("file not found".into()))?;
            let expected = expected_sha256_override
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .or_else(|| file.expected_sha256.clone());
            (
                inner.receive_dir.clone(),
                rec.purpose,
                file.rel_path.clone(),
                file.size,
                file.total_chunks,
                file.received_chunks.len() as u64,
                file.part_path.clone(),
                file.state_path.clone(),
                expected,
            )
        };

        if received_count != total_chunks {
            return Err(BeamDropError::BadRequest(format!(
                "file '{}' incomplete: received {}/{} chunks",
                rel_path, received_count, total_chunks
            )));
        }

        // Handle 0-byte files cleanly.
        if file_size == 0 && !part_path.exists() {
            if let Some(parent) = part_path.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| BeamDropError::Io(e.to_string()))?;
            }
            tokio::fs::write(&part_path, &[])
                .await
                .map_err(|e| BeamDropError::Io(e.to_string()))?;
        }

        let actual_sha = compute_file_sha256(&part_path).await?;
        if let Some(ref exp) = expected_sha {
            if !actual_sha.eq_ignore_ascii_case(exp) {
                // Remove corrupted partial data so the next attempt starts clean.
                let _ = tokio::fs::remove_file(&part_path).await;
                let _ = tokio::fs::remove_file(&state_path).await;
                self.mark_file_failed(
                    transfer_id,
                    file_id,
                    format!("SHA-256 mismatch (expected {}, got {})", exp, actual_sha),
                )
                .await;
                return Err(BeamDropError::ChecksumMismatch {
                    expected: exp.clone(),
                    actual: actual_sha,
                });
            }
        }

        let target_root = if purpose == TransferPurpose::Share {
            Self::outbox_dir(&receive_dir)
        } else {
            receive_dir.clone()
        };
        tokio::fs::create_dir_all(&target_root)
            .await
            .map_err(|e| BeamDropError::Io(format!("create target dir: {}", e)))?;

        let rel_clean = sanitize_relative_path(&rel_path)?;
        let candidate = safe_join_inside_root(&target_root, &rel_clean)?;
        if let Some(parent) = candidate.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| BeamDropError::Io(format!("create target subfolder: {}", e)))?;
        }
        let final_path = resolve_collision_path(&candidate);
        move_file_atomic(&part_path, &final_path).await?;
        let _ = tokio::fs::remove_file(&state_path).await;

        let saved_display = final_path
            .strip_prefix(&target_root)
            .map(path_to_slash_string)
            .unwrap_or_else(|_| rel_path.clone());

        let (file_snapshot, transfer_snapshot) = {
            let mut inner = self.inner.write().await;
            let rec = inner
                .transfers
                .get_mut(transfer_id)
                .ok_or_else(|| BeamDropError::NotFound("transfer not found".into()))?;
            let f = rec
                .files
                .iter_mut()
                .find(|f| f.file_id == file_id)
                .ok_or_else(|| BeamDropError::NotFound("file not found".into()))?;
            f.bytes_received = f.size;
            f.verified_sha256 = Some(actual_sha.clone());
            f.sha256_verified = expected_sha.is_some();
            f.status = TransferStatus::Completed;
            f.saved_path = Some(saved_display.clone());
            f.error = None;
            let f_snap = f.clone();

            rec.bytes_transferred = rec.files.iter().map(|x| x.bytes_received).sum();
            rec.updated_at_ms = now_ms();
            if rec.files.iter().all(|x| x.status == TransferStatus::Completed) {
                rec.status = TransferStatus::Completed;
            }
            let t_snap = rec.clone();

            if purpose == TransferPurpose::Share {
                let file_name = final_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file")
                    .to_string();
                let item = SharedItem {
                    id: Uuid::new_v4().to_string(),
                    name: file_name,
                    rel_path: saved_display,
                    size: file_size,
                    sha256: Some(actual_sha),
                    download_count: 0,
                    disk_path: final_path,
                    added_at_ms: now_ms(),
                };
                inner.shared.insert(item.id.clone(), item);
            }

            (f_snap, t_snap)
        };

        if purpose == TransferPurpose::Share {
            self.emit(TransferEvent::SharedUpdated);
        }
        self.emit(TransferEvent::TransferUpdated {
            transfer: transfer_snapshot,
        });
        Ok(file_snapshot)
    }

    async fn mark_file_failed(&self, transfer_id: &str, file_id: &str, message: String) {
        let updated = {
            let mut inner = self.inner.write().await;
            let Some(rec) = inner.transfers.get_mut(transfer_id) else {
                return;
            };
            if let Some(f) = rec.files.iter_mut().find(|f| f.file_id == file_id) {
                f.status = TransferStatus::Failed;
                f.error = Some(message.clone());
            }
            rec.status = TransferStatus::Failed;
            rec.error = Some(message);
            rec.updated_at_ms = now_ms();
            rec.clone()
        };
        self.emit(TransferEvent::TransferUpdated { transfer: updated });
    }

    pub async fn set_transfer_status(
        &self,
        transfer_id: &str,
        new_status: TransferStatus,
    ) -> Result<TransferRecord, BeamDropError> {
        let updated = {
            let mut inner = self.inner.write().await;
            let rec = inner
                .transfers
                .get_mut(transfer_id)
                .ok_or_else(|| BeamDropError::NotFound("transfer not found".into()))?;
            // Reject invalid state transitions after terminal states.
            if matches!(
                rec.status,
                TransferStatus::Completed | TransferStatus::Rejected
            ) {
                return Ok(rec.clone());
            }
            rec.status = new_status;
            rec.updated_at_ms = now_ms();
            rec.clone()
        };
        self.emit(TransferEvent::TransferUpdated {
            transfer: updated.clone(),
        });
        Ok(updated)
    }

    pub async fn get_transfer(&self, transfer_id: &str) -> Option<TransferRecord> {
        self.inner.read().await.transfers.get(transfer_id).cloned()
    }

    pub async fn list_transfers(&self, owner_filter: Option<&str>) -> Vec<TransferRecord> {
        let inner = self.inner.read().await;
        inner
            .order
            .iter()
            .filter_map(|id| inner.transfers.get(id))
            .filter(|rec| match owner_filter {
                None => true,
                Some(tok) => rec.owner_token.as_deref() == Some(tok),
            })
            .cloned()
            .collect()
    }

    /// Register a local file or folder recursively so zero-install browsers can download it.
    pub async fn register_shared_path(&self, path: &Path) -> Result<Vec<SharedItem>, BeamDropError> {
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|e| BeamDropError::NotFound(format!("{:?}: {}", path, e)))?;

        let mut entries = Vec::new();
        if meta.is_file() {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| BeamDropError::InvalidPath("invalid file name".into()))?
                .to_string();
            let sha = if meta.len() <= 64 * 1024 * 1024 {
                compute_file_sha256(path).await.ok()
            } else {
                None
            };
            entries.push(SharedItem {
                id: Uuid::new_v4().to_string(),
                name: name.clone(),
                rel_path: name,
                size: meta.len(),
                sha256: sha,
                download_count: 0,
                disk_path: path.to_path_buf(),
                added_at_ms: now_ms(),
            });
        } else if meta.is_dir() {
            let root_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("shared")
                .to_string();
            let collected = collect_files_recursive(path)?;
            for (rel, full) in collected {
                let fmeta = tokio::fs::metadata(&full)
                    .await
                    .map_err(|e| BeamDropError::Io(e.to_string()))?;
                let display_rel = format!("{}/{}", root_name, path_to_slash_string(&rel));
                let file_name = full
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file")
                    .to_string();
                entries.push(SharedItem {
                    id: Uuid::new_v4().to_string(),
                    name: file_name,
                    rel_path: display_rel,
                    size: fmeta.len(),
                    sha256: None, // Computed lazily on download to avoid blocking large folders.
                    download_count: 0,
                    disk_path: full,
                    added_at_ms: now_ms(),
                });
            }
        } else {
            return Err(BeamDropError::BadRequest("path is neither file nor directory".into()));
        }

        let mut inner = self.inner.write().await;
        for item in &entries {
            inner.shared.insert(item.id.clone(), item.clone());
        }
        drop(inner);
        self.emit(TransferEvent::SharedUpdated);
        Ok(entries)
    }

    pub async fn list_shared(&self) -> Vec<SharedItem> {
        let inner = self.inner.read().await;
        let mut items: Vec<SharedItem> = inner.shared.values().cloned().collect();
        items.sort_by(|a, b| b.added_at_ms.cmp(&a.added_at_ms).then_with(|| a.rel_path.cmp(&b.rel_path)));
        items
    }

    pub async fn get_shared(&self, id: &str) -> Option<SharedItem> {
        self.inner.read().await.shared.get(id).cloned()
    }

    pub async fn mark_shared_downloaded(&self, id: &str) {
        let updated = {
            let mut inner = self.inner.write().await;
            if let Some(item) = inner.shared.get_mut(id) {
                item.download_count = item.download_count.saturating_add(1);
                true
            } else {
                false
            }
        };
        if updated {
            self.emit(TransferEvent::SharedUpdated);
        }
    }

    pub async fn remove_shared(&self, id: &str) -> bool {
        let (removed_item, outbox_root) = {
            let mut inner = self.inner.write().await;
            let root = Self::outbox_dir(&inner.receive_dir);
            (inner.shared.remove(id), root)
        };
        if let Some(item) = removed_item {
            if item.disk_path.starts_with(&outbox_root) {
                let _ = tokio::fs::remove_file(&item.disk_path).await;
            }
            self.emit(TransferEvent::SharedUpdated);
            true
        } else {
            false
        }
    }
}

pub fn collect_files_recursive(root: &Path) -> Result<Vec<(PathBuf, PathBuf)>, BeamDropError> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| BeamDropError::Io(format!("read_dir {:?}: {}", dir, e)))?;
        for entry in entries {
            let entry = entry.map_err(|e| BeamDropError::Io(e.to_string()))?;
            let path = entry.path();
            let ft = entry
                .file_type()
                .map_err(|e| BeamDropError::Io(e.to_string()))?;
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| BeamDropError::InvalidPath(e.to_string()))?
                    .to_path_buf();
                out.push((rel, path));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

pub async fn compute_file_sha256(path: &Path) -> Result<String, BeamDropError> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| BeamDropError::Io(format!("open {:?}: {}", path, e)))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| BeamDropError::Io(format!("read {:?}: {}", path, e)))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

async fn persist_part_state(path: &Path, state: &PersistedPartState) -> Result<(), BeamDropError> {
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec(state).map_err(|e| BeamDropError::Io(e.to_string()))?;
    tokio::fs::write(&tmp, &json)
        .await
        .map_err(|e| BeamDropError::Io(e.to_string()))?;
    tokio::fs::rename(&tmp, path)
        .await
        .map_err(|e| BeamDropError::Io(e.to_string()))?;
    Ok(())
}

async fn move_file_atomic(src: &Path, dst: &Path) -> Result<(), BeamDropError> {
    match tokio::fs::rename(src, dst).await {
        Ok(()) => Ok(()),
        Err(_) => {
            // Fallback for cross-filesystem moves.
            tokio::fs::copy(src, dst)
                .await
                .map_err(|e| BeamDropError::Io(format!("copy {:?} -> {:?}: {}", src, dst, e)))?;
            let _ = tokio::fs::remove_file(src).await;
            Ok(())
        }
    }
}

fn compute_resume_key(
    rel_path: &str,
    size: u64,
    expected_sha256: Option<&str>,
    last_modified: Option<u64>,
) -> String {
    let mut h = Sha256::new();
    h.update(rel_path.as_bytes());
    h.update(b"|");
    h.update(size.to_le_bytes());
    h.update(b"|");
    if let Some(sha) = expected_sha256 {
        h.update(b"sha:");
        h.update(sha.as_bytes());
    } else if let Some(lm) = last_modified {
        h.update(b"lm:");
        h.update(lm.to_le_bytes());
    } else {
        h.update(b"none");
    }
    hex::encode(&h.finalize()[..16])
}

fn sum_received_bytes(chunks: &BTreeSet<u64>, chunk_size: u64, file_size: u64) -> u64 {
    let mut total = 0u64;
    for &c in chunks {
        let start = c * chunk_size;
        if start < file_size {
            total = total.saturating_add((file_size - start).min(chunk_size));
        }
    }
    total
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
