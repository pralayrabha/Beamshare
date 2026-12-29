use std::collections::{BTreeSet, HashMap};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::RwLock;

use crate::file_picker::{
    path_to_slash_string, resolve_collision_path, safe_join_inside_root, sanitize_relative_path,
};
use crate::file_verification::{digests_match, sha256_hex_bytes, verify_file_sha256};
use crate::notification_manager::{BeamshareEvent, NotificationManager};
use crate::transfer_protocol::{FileResumeInfo, TransferFileSummary};
use crate::BeamshareError;

const PARTIAL_DIR_NAME: &str = ".beamshare-partial";
const STATE_FLUSH_INTERVAL_CHUNKS: usize = 32;
const STATE_FLUSH_INTERVAL_MS: u64 = 2500;
const PROGRESS_EMIT_INTERVAL_MS: u64 = 100;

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

struct ActiveFileIo {
    part_path: PathBuf,
    part_file: Option<std::fs::File>,
    file_cursor: u64,
    stream_hasher: Option<Sha256>,
    next_hash_chunk: u64,
}

struct ActiveReceiveFile {
    rel_path: String,
    size: u64,
    chunk_size: usize,
    total_chunks: u64,
    received_chunks: BTreeSet<u64>,
    part_path: PathBuf,
    state_path: PathBuf,
    io: Arc<std::sync::Mutex<ActiveFileIo>>,
    dirty_chunks: usize,
    last_state_flush_ms: u64,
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
    last_emit_ms: RwLock<HashMap<String, u64>>,
    notifier: NotificationManager,
}

impl TransferManager {
    pub fn new(notifier: NotificationManager) -> Self {
        Self {
            snapshots: RwLock::new(HashMap::new()),
            order: RwLock::new(Vec::new()),
            receives: RwLock::new(HashMap::new()),
            last_emit_ms: RwLock::new(HashMap::new()),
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
        self.snapshots.write().await.insert(id.clone(), snap.clone());
        if emit_progress {
            self.last_emit_ms.write().await.insert(id, now_ms());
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
        let now = now_ms();
        let (snap, should_emit) = {
            let mut map = self.snapshots.write().await;
            let Some(s) = map.get_mut(transfer_id) else {
                return;
            };
            let state_changed = s.state != state;
            let finished = bytes_transferred >= s.total_bytes;
            let starting = s.bytes_transferred == 0 && bytes_transferred > 0;
            s.current_file = current_file.to_string();
            s.bytes_transferred = bytes_transferred.min(s.total_bytes);
            s.speed_bps = speed_bps;
            s.state = state;
            s.updated_at_ms = now;
            let mut emit = state_changed || finished || starting;
            if !emit {
                let mut last = self.last_emit_ms.write().await;
                let prev = last.get(transfer_id).copied().unwrap_or(0);
                if now.saturating_sub(prev) >= PROGRESS_EMIT_INTERVAL_MS {
                    last.insert(transfer_id.to_string(), now);
                    emit = true;
                }
            } else {
                self.last_emit_ms
                    .write()
                    .await
                    .insert(transfer_id.to_string(), now);
            }
            (if emit { Some(s.clone()) } else { None }, emit)
        };
        if should_emit {
            if let Some(snap) = snap {
                self.notifier
                    .emit(BeamshareEvent::TransferProgress { transfer: snap });
            }
        }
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
            let fresh_start = received_chunks.is_empty();
            let io_state = Arc::new(std::sync::Mutex::new(ActiveFileIo {
                part_path: part_path.clone(),
                part_file: None,
                file_cursor: 0,
                stream_hasher: if fresh_start { Some(Sha256::new()) } else { None },
                next_hash_chunk: 0,
            }));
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
                    io: io_state,
                    dirty_chunks: 0,
                    last_state_flush_ms: now_ms(),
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

    /// Writes a received chunk using a dedicated blocking thread and returns `(bytes_received, buf)`
    /// so callers can recycle the chunk buffer with zero heap allocation or zero-fill churn.
    pub async fn write_receive_chunk_owned(
        &self,
        transfer_id: &str,
        file_id: &str,
        chunk_index: u64,
        data: Vec<u8>,
        chunk_sha256: &str,
    ) -> Result<(u64, Vec<u8>), BeamshareError> {
        // Brief read lock to validate bounds and clone the per-file IO handle.
        let (io_handle, offset) = {
            let receives = self.receives.read().await;
            let sess = receives
                .get(transfer_id)
                .ok_or_else(|| BeamshareError::NotFound("receive session missing".into()))?;
            let file = sess
                .files
                .get(file_id)
                .ok_or_else(|| BeamshareError::NotFound("file missing in receive session".into()))?;
            if chunk_index >= file.total_chunks {
                return Err(BeamshareError::BadRequest("chunk index out of range".into()));
            }
            let offset = chunk_index * file.chunk_size as u64;
            let expected_len = file.size.saturating_sub(offset).min(file.chunk_size as u64);
            if data.len() as u64 != expected_len {
                return Err(BeamshareError::BadRequest("chunk length mismatch".into()));
            }
            (file.io.clone(), offset)
        };

        let expected_sha = if chunk_sha256.is_empty() {
            None
        } else {
            Some(chunk_sha256.trim().to_string())
        };

        // Run optional chunk SHA-256, direct std::fs write, and streaming full-file SHA-256 off the Tokio worker.
        let data = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, BeamshareError> {
            if let Some(ref exp) = expected_sha {
                let actual_sha = sha256_hex_bytes(&data);
                if !actual_sha.eq_ignore_ascii_case(exp) {
                    return Err(BeamshareError::ChecksumMismatch {
                        expected: exp.clone(),
                        actual: actual_sha,
                    });
                }
            }

            let mut io = io_handle
                .lock()
                .map_err(|_| BeamshareError::Io("receive file lock poisoned".into()))?;
            if io.part_file.is_none() {
                let fh = std::fs::OpenOptions::new()
                    .create(true)
                    .read(true)
                    .write(true)
                    .open(&io.part_path)
                    .map_err(|e| BeamshareError::Io(e.to_string()))?;
                io.part_file = Some(fh);
                io.file_cursor = 0;
            }
            let need_seek = io.file_cursor != offset;
            if let Some(fh) = io.part_file.as_mut() {
                if need_seek {
                    fh.seek(SeekFrom::Start(offset))
                        .map_err(|e| BeamshareError::Io(e.to_string()))?;
                }
                fh.write_all(&data)
                    .map_err(|e| BeamshareError::Io(e.to_string()))?;
            }
            io.file_cursor = offset + data.len() as u64;

            let should_hash = chunk_index == io.next_hash_chunk;
            if should_hash {
                if let Some(hasher) = io.stream_hasher.as_mut() {
                    hasher.update(&data);
                }
                io.next_hash_chunk += 1;
            } else if io.stream_hasher.is_some() {
                io.stream_hasher = None;
            }

            Ok(data)
        })
        .await
        .map_err(|e| BeamshareError::Io(format!("chunk write task failed: {e}")))??;

        let now = now_ms();
        let (pending_state, rel_path, file_bytes) = {
            let mut receives = self.receives.write().await;
            let sess = receives
                .get_mut(transfer_id)
                .ok_or_else(|| BeamshareError::NotFound("receive session missing".into()))?;
            let sender_id = sess.sender_id.clone();
            let file = sess
                .files
                .get_mut(file_id)
                .ok_or_else(|| BeamshareError::NotFound("file missing in receive session".into()))?;

            file.received_chunks.insert(chunk_index);
            file.dirty_chunks += 1;
            let bytes = sum_bytes(&file.received_chunks, file.chunk_size as u64, file.size);

            let should_flush_state = file.dirty_chunks >= STATE_FLUSH_INTERVAL_CHUNKS
                || now.saturating_sub(file.last_state_flush_ms) >= STATE_FLUSH_INTERVAL_MS
                || file.received_chunks.len() as u64 == file.total_chunks;
            let pending = if should_flush_state {
                file.dirty_chunks = 0;
                file.last_state_flush_ms = now;
                Some((
                    file.state_path.clone(),
                    PersistedPartialState {
                        sender_id,
                        rel_path: file.rel_path.clone(),
                        size: file.size,
                        chunk_size: file.chunk_size,
                        total_chunks: file.total_chunks,
                        received_chunks: file.received_chunks.iter().copied().collect::<Vec<_>>(),
                    },
                ))
            } else {
                None
            };

            (pending, file.rel_path.clone(), bytes)
        };

        if let Some((state_path, payload)) = pending_state {
            persist_partial_state(&state_path, &payload).await?;
        }

        // Update total progress snapshot (emit throttled at 10 Hz so IPC never stalls transfers).
        let snap_to_emit = {
            let mut map = self.snapshots.write().await;
            if let Some(s) = map.get_mut(transfer_id) {
                if let Some(f) = s.files.iter_mut().find(|f| f.file_id == file_id) {
                    f.bytes_transferred = file_bytes;
                }
                let prev = s.bytes_transferred;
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

                let finished = total_now >= s.total_bytes;
                let mut last = self.last_emit_ms.write().await;
                let prev_emit = last.get(transfer_id).copied().unwrap_or(0);
                if finished || now.saturating_sub(prev_emit) >= PROGRESS_EMIT_INTERVAL_MS {
                    last.insert(transfer_id.to_string(), now);
                    Some(s.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(s) = snap_to_emit {
            self.notifier
                .emit(BeamshareEvent::TransferProgress { transfer: s });
        }
        Ok((file_bytes, data))
    }

    pub async fn write_receive_chunk(
        &self,
        transfer_id: &str,
        file_id: &str,
        chunk_index: u64,
        data: &[u8],
        chunk_sha256: &str,
    ) -> Result<u64, BeamshareError> {
        let (bytes, _) = self
            .write_receive_chunk_owned(transfer_id, file_id, chunk_index, data.to_vec(), chunk_sha256)
            .await?;
        Ok(bytes)
    }

    pub async fn finalize_receive_file(
        &self,
        transfer_id: &str,
        file_id: &str,
        expected_sha256: &str,
    ) -> Result<(String, String), BeamshareError> {
        let (download_dir, rel_path, size, total_chunks, got_count, part_path, state_path, io_handle) = {
            let receives = self.receives.read().await;
            let sess = receives
                .get(transfer_id)
                .ok_or_else(|| BeamshareError::NotFound("receive session missing".into()))?;
            let download_dir = sess.download_dir.clone();
            let f = sess
                .files
                .get(file_id)
                .ok_or_else(|| BeamshareError::NotFound("file missing".into()))?;
            (
                download_dir,
                f.rel_path.clone(),
                f.size,
                f.total_chunks,
                f.received_chunks.len() as u64,
                f.part_path.clone(),
                f.state_path.clone(),
                f.io.clone(),
            )
        };

        let stream_hash = tokio::task::spawn_blocking(move || {
            let Ok(mut io) = io_handle.lock() else {
                return None;
            };
            if let Some(mut fh) = io.part_file.take() {
                let _ = fh.flush();
                drop(fh);
            }
            if io.next_hash_chunk == total_chunks {
                io.stream_hasher.take().map(|h| hex::encode(h.finalize()))
            } else {
                io.stream_hasher = None;
                None
            }
        })
        .await
        .ok()
        .flatten();

        if got_count != total_chunks {
            return Err(BeamshareError::BadRequest("file incomplete".into()));
        }

        if size == 0 && !part_path.exists() {
            tokio::fs::write(&part_path, &[])
                .await
                .map_err(|e| BeamshareError::Io(e.to_string()))?;
        }

        let actual_sha = match stream_hash {
            Some(computed) => {
                if !digests_match(&computed, expected_sha256) {
                    let _ = tokio::fs::remove_file(&part_path).await;
                    let _ = tokio::fs::remove_file(&state_path).await;
                    return Err(BeamshareError::ChecksumMismatch {
                        expected: expected_sha256.to_string(),
                        actual: computed,
                    });
                }
                computed
            }
            None => match verify_file_sha256(&part_path, expected_sha256).await {
                Ok(s) => s,
                Err(e) => {
                    let _ = tokio::fs::remove_file(&part_path).await;
                    let _ = tokio::fs::remove_file(&state_path).await;
                    return Err(e);
                }
            },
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
        self.last_emit_ms.write().await.remove(transfer_id);
        if let Some(sess) = self.receives.write().await.remove(transfer_id) {
            for (_, f) in sess.files {
                // Ensure file handle is closed before deleting (required on Windows NTFS).
                if let Ok(mut io) = f.io.lock() {
                    let _ = io.part_file.take();
                }
                if !f.completed {
                    let _ = tokio::fs::remove_file(&f.part_path).await;
                    let _ = tokio::fs::remove_file(&f.state_path).await;
                }
            }
        }
    }

    /// Flush dirty resume state & drop in-memory handles without deleting `.part` files (preserves resume!).
    pub async fn detach_interrupted_receive(&self, transfer_id: &str) {
        self.last_emit_ms.write().await.remove(transfer_id);
        if let Some(sess) = self.receives.write().await.remove(transfer_id) {
            let sender_id = sess.sender_id;
            for (_, f) in sess.files {
                if let Ok(mut io) = f.io.lock() {
                    if let Some(mut fh) = io.part_file.take() {
                        let _ = fh.flush();
                    }
                }
                if !f.completed && f.dirty_chunks > 0 {
                    let payload = PersistedPartialState {
                        sender_id: sender_id.clone(),
                        rel_path: f.rel_path,
                        size: f.size,
                        chunk_size: f.chunk_size,
                        total_chunks: f.total_chunks,
                        received_chunks: f.received_chunks.into_iter().collect(),
                    };
                    let _ = persist_partial_state(&f.state_path, &payload).await;
                }
            }
        }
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

async fn persist_partial_state(
    state_path: &Path,
    payload: &PersistedPartialState,
) -> Result<(), BeamshareError> {
    let state_json =
        serde_json::to_vec(payload).map_err(|e| BeamshareError::Io(e.to_string()))?;
    let tmp = state_path.with_extension("json.tmp");
    tokio::fs::write(&tmp, state_json)
        .await
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    tokio::fs::rename(&tmp, state_path)
        .await
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    Ok(())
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
