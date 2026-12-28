use std::collections::{BTreeSet, HashMap};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::RwLock;

use crate::file_picker::{
    path_to_slash_string, resolve_collision_path, safe_join_inside_root, sanitize_relative_path,
};
use crate::file_verification::{sha256_hex_bytes, verify_file_sha256};
use crate::notification_manager::{BeamshareEvent, NotificationManager};
use crate::transfer_protocol::{FileResumeInfo, TransferFileSummary};
use crate::BeamshareError;

const PARTIAL_DIR_NAME: &str = ".beamshare-partial";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Send,
    Receive,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    Connecting,
    WaitingApproval,
    Transferring,
    Completed,
    Cancelled,
    Rejected,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferFileSnapshot {
    pub file_id: String,
    pub name: String,
    pub rel_path: String,
    pub size: u64,
    pub bytes_transferred: u64,
    pub sha256: Option<String>,
    pub sha256_verified: bool,
    pub saved_path: Option<String>,
    pub state: TransferState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferSnapshot {
    pub transfer_id: String,
    pub direction: TransferDirection,
    pub peer_name: String,
    pub peer_ip: String,
    pub state: TransferState,
    pub total_bytes: u64,
    pub bytes_transferred: u64,
    pub resumed_bytes: u64,
    pub speed_bps: f64,
    pub current_file: String,
    pub error: Option<String>,
    pub files: Vec<TransferFileSnapshot>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedPartialState {
    sender_id: String,
    rel_path: String,
    size: u64,
    chunk_size: usize,
    total_chunks: u64,
    received_chunks: Vec<u64>,
}

struct ActiveReceiveFile {
    rel_path: String,
    size: u64,
    chunk_size: usize,
    total_chunks: u64,
    received_chunks: BTreeSet<u64>,
    part_path: PathBuf,
    state_path: PathBuf,
    completed: bool,
}

struct ActiveReceiveSession {
    sender_id: String,
    download_dir: PathBuf,
    files: HashMap<String, ActiveReceiveFile>,
}

/// Manages active transfer progress, chunked `.part` resume state, SHA-256 verification, and cancel cleanup.
pub struct TransferManager {
    snapshots: RwLock<HashMap<String, TransferSnapshot>>,
    order: RwLock<Vec<String>>,
    receives: RwLock<HashMap<String, ActiveReceiveSession>>,
    notifier: NotificationManager,
}

impl TransferManager {
    pub fn new(notifier: NotificationManager) -> Self {
        Self {
            snapshots: RwLock::new(HashMap::new()),
            order: RwLock::new(Vec::new()),
            receives: RwLock::new(HashMap::new()),
            notifier,
        }
    }

    pub async fn list_transfers(&self) -> Vec<TransferSnapshot> {
        let order = self.order.read().await;
        let snaps = self.snapshots.read().await;
        order.iter().filter_map(|id| snaps.get(id).cloned()).collect()
    }

    pub async fn upsert_snapshot(&self, snap: TransferSnapshot, emit_progress: bool) {
        let id = snap.transfer_id.clone();
        {
            let mut order = self.order.write().await;
            if !order.contains(&id) {
                order.insert(0, id.clone());
                if order.len() > 80 {
                    order.pop();
                }
            }
        }
        self.snapshots.write().await.insert(id, snap.clone());
        if emit_progress {
            self.notifier
                .emit(BeamshareEvent::TransferProgress { transfer: snap });
        }
    }

    pub async fn update_progress(
        &self,
        transfer_id: &str,
        current_file: &str,
        bytes_transferred: u64,
        speed_bps: f64,
        state: TransferState,
    ) {
        let snap = {
            let mut map = self.snapshots.write().await;
            let Some(s) = map.get_mut(transfer_id) else {
                return;
            };
            s.current_file = current_file.to_string();
            s.bytes_transferred = bytes_transferred.min(s.total_bytes);
            s.speed_bps = speed_bps;
            s.state = state;
            s.updated_at_ms = now_ms();
            s.clone()
        };
        self.notifier
            .emit(BeamshareEvent::TransferProgress { transfer: snap });
    }

    pub async fn mark_file_done(
        &self,
        transfer_id: &str,
        file_id: &str,
        sha256: Option<String>,
        verified: bool,
        saved_path: Option<String>,
    ) {
        let snap = {
            let mut map = self.snapshots.write().await;
            let Some(s) = map.get_mut(transfer_id) else {
                return;
            };
            if let Some(f) = s.files.iter_mut().find(|f| f.file_id == file_id) {
                f.bytes_transferred = f.size;
                f.sha256 = sha256;
                f.sha256_verified = verified;
                f.saved_path = saved_path;
                f.state = TransferState::Completed;
            }
            s.bytes_transferred = s.files.iter().map(|f| f.bytes_transferred).sum();
            s.updated_at_ms = now_ms();
            s.clone()
        };
        self.notifier
            .emit(BeamshareEvent::TransferProgress { transfer: snap });
    }

    pub async fn finish_transfer(&self, transfer_id: &str) -> Option<TransferSnapshot> {
        let snap = {
            let mut map = self.snapshots.write().await;
            let s = map.get_mut(transfer_id)?;
            s.state = TransferState::Completed;
            s.bytes_transferred = s.total_bytes;
            s.updated_at_ms = now_ms();
            s.clone()
        };
        self.notifier
            .emit(BeamshareEvent::TransferCompleted { transfer: snap.clone() });
        Some(snap)
    }

    pub async fn mark_terminal(
        &self,
        transfer_id: &str,
        state: TransferState,
        error: Option<String>,
    ) -> Option<TransferSnapshot> {
        let snap = {
            let mut map = self.snapshots.write().await;
            let s = map.get_mut(transfer_id)?;
            s.state = state;
            s.error = error;
            s.speed_bps = 0.0;
            s.updated_at_ms = now_ms();
            s.clone()
        };
        self.notifier
            .emit(BeamshareEvent::TransferProgress { transfer: snap.clone() });
        Some(snap)
    }

    /// Prepare incoming receive session and inspect any resumable partial chunks.
    pub async fn init_receive(
        &self,
        transfer_id: &str,
        sender_id: &str,
        sender_name: &str,
        sender_ip: &str,
        download_dir: &Path,
        chunk_size: usize,
        files: &[TransferFileSummary],
    ) -> Result<(Vec<FileResumeInfo>, u64), BeamshareError> {
        let partial_dir = download_dir.join(PARTIAL_DIR_NAME);
        tokio::fs::create_dir_all(&partial_dir)
            .await
            .map_err(|e| BeamshareError::Io(format!("create partial dir: {e}")))?;

        let mut active_files = HashMap::new();
        let mut resume_infos = Vec::with_capacity(files.len());
        let mut file_snaps = Vec::with_capacity(files.len());
        let mut total_bytes = 0u64;
        let mut resumed_bytes = 0u64;

        for f in files {
            let clean_rel = sanitize_relative_path(&f.rel_path)?;
            let rel_slash = path_to_slash_string(&clean_rel);
            let _ = safe_join_inside_root(download_dir, &clean_rel)?;
            let total_chunks = if f.size == 0 {
                0
            } else {
                f.size.div_ceil(chunk_size as u64)
            };

            let key = compute_partial_key(sender_id, &rel_slash, f.size);
            let part_path = partial_dir.join(format!("{key}.part"));
            let state_path = partial_dir.join(format!("{key}.json"));

            let mut received_chunks = BTreeSet::new();
            if part_path.exists() && state_path.exists() {
                if let Ok(raw) = tokio::fs::read_to_string(&state_path).await {
                    if let Ok(saved) = serde_json::from_str::<PersistedPartialState>(&raw) {
                        if saved.sender_id == sender_id
                            && saved.rel_path == rel_slash
                            && saved.size == f.size
                            && saved.chunk_size == chunk_size
                            && saved.total_chunks == total_chunks
                        {
                            if let Ok(meta) = tokio::fs::metadata(&part_path).await {
                                for c in saved.received_chunks {
                                    let end = ((c + 1) * chunk_size as u64).min(f.size);
                                    if c < total_chunks && meta.len() >= end {
                                        received_chunks.insert(c);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let bytes_got = sum_bytes(&received_chunks, chunk_size as u64, f.size);
            total_bytes = total_bytes.saturating_add(f.size);
            resumed_bytes = resumed_bytes.saturating_add(bytes_got);

            resume_infos.push(FileResumeInfo {
                file_id: f.id.clone(),
                received_chunks: received_chunks.iter().copied().collect(),
            });
            file_snaps.push(TransferFileSnapshot {
                file_id: f.id.clone(),
                name: f.name.clone(),
                rel_path: rel_slash.clone(),
                size: f.size,
                bytes_transferred: bytes_got,
                sha256: None,
                sha256_verified: false,
                saved_path: None,
                state: TransferState::Transferring,
            });
            active_files.insert(
                f.id.clone(),
                ActiveReceiveFile {
                    rel_path: rel_slash,
                    size: f.size,
                    chunk_size,
                    total_chunks,
                    received_chunks,
                    part_path,
                    state_path,
                    completed: false,
                },
            );
        }

        self.receives.write().await.insert(
            transfer_id.to_string(),
            ActiveReceiveSession {
                sender_id: sender_id.to_string(),
                download_dir: download_dir.to_path_buf(),
                files: active_files,
            },
        );

        let now = now_ms();
        self.upsert_snapshot(
            TransferSnapshot {
                transfer_id: transfer_id.to_string(),
                direction: TransferDirection::Receive,
                peer_name: sender_name.to_string(),
                peer_ip: sender_ip.to_string(),
                state: TransferState::Transferring,
                total_bytes,
                bytes_transferred: resumed_bytes,
                resumed_bytes,
                speed_bps: 0.0,
                current_file: files.first().map(|f| f.name.clone()).unwrap_or_default(),
                error: None,
                files: file_snaps,
                created_at_ms: now,
                updated_at_ms: now,
            },
            true,
        )
        .await;

        Ok((resume_infos, resumed_bytes))
    }

    pub async fn write_receive_chunk(
        &self,
        transfer_id: &str,
        file_id: &str,
        chunk_index: u64,
        data: &[u8],
        chunk_sha256: &str,
    ) -> Result<u64, BeamshareError> {
        let actual_sha = sha256_hex_bytes(data);
        if !actual_sha.eq_ignore_ascii_case(chunk_sha256.trim()) {
            return Err(BeamshareError::ChecksumMismatch {
                expected: chunk_sha256.to_string(),
                actual: actual_sha,
            });
        }

        let (part_path, state_path, sender_id, rel_path, file_size, chunk_size, total_chunks, updated_chunks, file_bytes) = {
            let mut receives = self.receives.write().await;
            let sess = receives
                .get_mut(transfer_id)
                .ok_or_else(|| BeamshareError::NotFound("receive session missing".into()))?;
            let file = sess
                .files
                .get_mut(file_id)
                .ok_or_else(|| BeamshareError::NotFound("file missing in receive session".into()))?;
            if chunk_index >= file.total_chunks {
                return Err(BeamshareError::BadRequest("chunk index out of range".into()));
            }
            let offset = chunk_index * file.chunk_size as u64;
            let expected_len = file.size.saturating_sub(offset).min(file.chunk_size as u64);
            if data.len() as u64 != expected_len {
                return Err(BeamshareError::BadRequest("chunk length mismatch".into()));
            }
            let mut fh = tokio::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open(&file.part_path)
                .await
                .map_err(|e| BeamshareError::Io(e.to_string()))?;
            fh.seek(SeekFrom::Start(offset))
                .await
                .map_err(|e| BeamshareError::Io(e.to_string()))?;
            fh.write_all(data)
                .await
                .map_err(|e| BeamshareError::Io(e.to_string()))?;
            fh.flush()
                .await
                .map_err(|e| BeamshareError::Io(e.to_string()))?;

            file.received_chunks.insert(chunk_index);
            let bytes = sum_bytes(&file.received_chunks, file.chunk_size as u64, file.size);
            (
                file.part_path.clone(),
                file.state_path.clone(),
                sess.sender_id.clone(),
                file.rel_path.clone(),
                file.size,
                file.chunk_size,
                file.total_chunks,
                file.received_chunks.iter().copied().collect::<Vec<_>>(),
                bytes,
            )
        };
        let _ = part_path;

        let state_json = serde_json::to_vec(&PersistedPartialState {
            sender_id,
            rel_path: rel_path.clone(),
            size: file_size,
            chunk_size,
            total_chunks,
            received_chunks: updated_chunks,
        })
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
        let tmp = state_path.with_extension("json.tmp");
        tokio::fs::write(&tmp, state_json)
            .await
            .map_err(|e| BeamshareError::Io(e.to_string()))?;
        tokio::fs::rename(&tmp, &state_path)
            .await
            .map_err(|e| BeamshareError::Io(e.to_string()))?;

        // Update total progress snapshot.
        let snap = {
            let mut map = self.snapshots.write().await;
            let s = map.get_mut(transfer_id);
            if let Some(s) = s {
                if let Some(f) = s.files.iter_mut().find(|f| f.file_id == file_id) {
                    f.bytes_transferred = file_bytes;
                }
                let prev = s.bytes_transferred;
                let now = now_ms();
                let dt = (now.saturating_sub(s.updated_at_ms).max(1)) as f64 / 1000.0;
                let total_now: u64 = s.files.iter().map(|f| f.bytes_transferred).sum();
                let inst = total_now.saturating_sub(prev) as f64 / dt;
                s.speed_bps = if s.speed_bps == 0.0 {
                    inst
                } else {
                    s.speed_bps * 0.65 + inst * 0.35
                };
                s.bytes_transferred = total_now;
                s.current_file = rel_path;
                s.updated_at_ms = now;
                Some(s.clone())
            } else {
                None
            }
        };
        if let Some(s) = snap {
            self.notifier
                .emit(BeamshareEvent::TransferProgress { transfer: s });
        }
        Ok(file_bytes)
    }

    pub async fn finalize_receive_file(
        &self,
        transfer_id: &str,
        file_id: &str,
        expected_sha256: &str,
    ) -> Result<(String, String), BeamshareError> {
        let (download_dir, rel_path, size, total_chunks, got_count, part_path, state_path) = {
            let receives = self.receives.read().await;
            let sess = receives
                .get(transfer_id)
                .ok_or_else(|| BeamshareError::NotFound("receive session missing".into()))?;
            let f = sess
                .files
                .get(file_id)
                .ok_or_else(|| BeamshareError::NotFound("file missing".into()))?;
            (
                sess.download_dir.clone(),
                f.rel_path.clone(),
                f.size,
                f.total_chunks,
                f.received_chunks.len() as u64,
                f.part_path.clone(),
                f.state_path.clone(),
            )
        };

        if got_count != total_chunks {
            return Err(BeamshareError::BadRequest("file incomplete".into()));
        }

        if size == 0 && !part_path.exists() {
            tokio::fs::write(&part_path, &[])
                .await
                .map_err(|e| BeamshareError::Io(e.to_string()))?;
        }

        let actual_sha = match verify_file_sha256(&part_path, expected_sha256).await {
            Ok(s) => s,
            Err(e) => {
                // Corrupt file — clean up partial files immediately so retry starts clean.
                let _ = tokio::fs::remove_file(&part_path).await;
                let _ = tokio::fs::remove_file(&state_path).await;
                return Err(e);
            }
        };

        let clean_rel = sanitize_relative_path(&rel_path)?;
        let candidate = safe_join_inside_root(&download_dir, &clean_rel)?;
        if let Some(parent) = candidate.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| BeamshareError::Io(e.to_string()))?;
        }
        let final_path = resolve_collision_path(&candidate);
        match tokio::fs::rename(&part_path, &final_path).await {
            Ok(()) => {}
            Err(_) => {
                tokio::fs::copy(&part_path, &final_path)
                    .await
                    .map_err(|e| BeamshareError::Io(e.to_string()))?;
                let _ = tokio::fs::remove_file(&part_path).await;
            }
        }
        let _ = tokio::fs::remove_file(&state_path).await;

        if let Some(sess) = self.receives.write().await.get_mut(transfer_id) {
            if let Some(f) = sess.files.get_mut(file_id) {
                f.completed = true;
            }
        }

        let saved_display = final_path.display().to_string();
        self.mark_file_done(transfer_id, file_id, Some(actual_sha.clone()), true, Some(saved_display.clone()))
            .await;
        Ok((actual_sha, saved_display))
    }

    /// Explicitly cancel/clean up ALL incomplete `.part` + `.state.json` files for a transfer.
    /// (Called on explicit Cancel/Reject; NOT called on unexpected network drop so resume works!)
    pub async fn cleanup_cancelled_receive(&self, transfer_id: &str) {
        if let Some(sess) = self.receives.write().await.remove(transfer_id) {
            for (_, f) in sess.files {
                if !f.completed {
                    let _ = tokio::fs::remove_file(&f.part_path).await;
                    let _ = tokio::fs::remove_file(&f.state_path).await;
                }
            }
        }
    }

    /// Drop in-memory handle without deleting `.part` files (preserves resume on disconnect!).
    pub async fn detach_interrupted_receive(&self, transfer_id: &str) {
        self.receives.write().await.remove(transfer_id);
    }

    pub async fn read_file_chunk(
        path: &Path,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, BeamshareError> {
        let mut fh = tokio::fs::File::open(path)
            .await
            .map_err(|e| BeamshareError::Io(format!("open {:?}: {}", path, e)))?;
        fh.seek(SeekFrom::Start(offset))
            .await
            .map_err(|e| BeamshareError::Io(e.to_string()))?;
        let mut buf = vec![0u8; len];
        fh.read_exact(&mut buf)
            .await
            .map_err(|e| BeamshareError::Io(e.to_string()))?;
        Ok(buf)
    }
}

fn compute_partial_key(sender_id: &str, rel_path: &str, size: u64) -> String {
    let mut h = Sha256::new();
    h.update(sender_id.as_bytes());
    h.update(b"|");
    h.update(rel_path.as_bytes());
    h.update(b"|");
    h.update(size.to_le_bytes());
    hex::encode(&h.finalize()[..16])
}

fn sum_bytes(chunks: &BTreeSet<u64>, chunk_size: u64, file_size: u64) -> u64 {
    chunks
        .iter()
        .map(|&c| {
            let start = c * chunk_size;
            if start < file_size {
                (file_size - start).min(chunk_size)
            } else {
                0
            }
        })
        .sum()
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
