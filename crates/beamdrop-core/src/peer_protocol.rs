use std::collections::BTreeSet;
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tracing::{info, warn};

use crate::crypto::{ct_eq, EncryptedChannel, EphemeralKeyPair, PairingManager};
use crate::path_safe::path_to_slash_string;
use crate::transfer::{
    collect_files_recursive, compute_file_sha256, InitFileRequest, TransferEvent, TransferManager,
    TransferStatus,
};
use crate::BeamDropError;

const MAX_FRAME_LEN: usize = 18 * 1024 * 1024;
const PROTOCOL_MAGIC: &[u8; 8] = b"BDRP0001";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HelloMsg {
    pub public_key: [u8; 32],
    pub nonce: [u8; 32],
    pub device_id: String,
    pub device_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConfirmMsg {
    pub tag: [u8; 32],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum EncryptedControl {
    Init {
        chunk_size: usize,
        files: Vec<InitFileRequest>,
    },
    InitAck {
        transfer_id: String,
        chunk_size: usize,
        files: Vec<PeerFileResume>,
    },
    Chunk {
        file_id: String,
        chunk_index: u64,
        chunk_sha256: String,
        // Raw chunk bytes follow in the immediately next encrypted frame.
    },
    FinalizeFile {
        file_id: String,
        expected_sha256: String,
    },
    FileResult {
        file_id: String,
        ok: bool,
        verified_sha256: Option<String>,
        error: Option<String>,
    },
    Done,
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PeerFileResume {
    file_id: String,
    rel_path: String,
    received_chunks: Vec<u64>,
}

#[derive(Debug, Clone)]
pub struct PeerSendOptions {
    pub target_addr: String,
    pub pin: String,
    pub sender_name: String,
    pub sender_id: String,
    pub paths: Vec<PathBuf>,
    pub chunk_size: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct PeerSendProgress {
    pub transfer_id: String,
    pub peer_name: String,
    pub current_file: String,
    pub bytes_sent: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub resumed_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PeerSendResult {
    pub peer_name: String,
    pub files_sent: usize,
    pub total_bytes: u64,
    pub resumed_bytes: u64,
    pub elapsed_secs: f64,
    pub all_sha256_verified: bool,
}

/// Listen for incoming end-to-end encrypted BeamDrop peer transfers (X25519 + HKDF + ChaCha20-Poly1305).
pub async fn serve_encrypted_peers(
    listener: TcpListener,
    device_id: String,
    device_name: String,
    pairing: Arc<PairingManager>,
    transfers: Arc<TransferManager>,
    shutdown_rx: &mut broadcast::Receiver<()>,
) -> Result<(), BeamDropError> {
    loop {
        tokio::select! {
            _ = shutdown_rx.recv() => return Ok(()),
            accepted = listener.accept() => {
                let (stream, addr) = match accepted {
                    Ok(v) => v,
                    Err(e) => {
                        warn!("peer accept error: {}", e);
                        continue;
                    }
                };
                let p_pairing = pairing.clone();
                let p_transfers = transfers.clone();
                let d_id = device_id.clone();
                let d_name = device_name.clone();
                tokio::spawn(async move {
                    if let Err(err) = handle_peer_connection(
                        stream, addr, d_id, d_name, p_pairing, p_transfers
                    ).await {
                        warn!("encrypted peer session from {} ended: {}", addr, err);
                    }
                });
            }
        }
    }
}

async fn handle_peer_connection(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    device_id: String,
    device_name: String,
    pairing: Arc<PairingManager>,
    transfers: Arc<TransferManager>,
) -> Result<(), BeamDropError> {
    let client_ip = peer_addr.ip().to_string();
    pairing.check_peer_lockout(&client_ip).await?;

    // 1. Magic header check
    let mut magic = [0u8; 8];
    tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut magic))
        .await
        .map_err(|_| BeamDropError::Protocol("handshake timeout".into()))?
        .map_err(|e| BeamDropError::Io(e.to_string()))?;
    if &magic != PROTOCOL_MAGIC {
        return Err(BeamDropError::Protocol("invalid protocol magic".into()));
    }

    // 2. X25519 ephemeral key exchange
    let hello_raw = read_frame(&mut stream).await?;
    let client_hello: HelloMsg =
        serde_json::from_slice(&hello_raw).map_err(|e| BeamDropError::Protocol(e.to_string()))?;

    let server_kp = EphemeralKeyPair::generate();
    let server_hello = HelloMsg {
        public_key: server_kp.public,
        nonce: server_kp.nonce,
        device_id,
        device_name,
    };
    let server_nonce = server_kp.nonce;
    write_frame(&mut stream, &serde_json::to_vec(&server_hello).unwrap()).await?;

    let pin = pairing.current_pin().await;
    let mut channel = server_kp.derive_channel(
        client_hello.public_key,
        &client_hello.nonce,
        &server_nonce,
        &pin,
        false,
    )?;

    // 3. Mutual encrypted key-confirmation tag (proves PIN without ever sending PIN in cleartext!)
    let client_confirm_ct = read_frame(&mut stream).await?;
    let client_confirm_pt = match channel.decrypt(&client_confirm_ct) {
        Ok(pt) => pt,
        Err(err) => {
            let (remaining, rotated, lock_secs) = pairing.record_failed_pin(&client_ip).await;
            let msg = if rotated {
                format!("Too many wrong PIN attempts from {}. PIN rotated; retry in {}s.", client_ip, lock_secs)
            } else {
                format!("Rejected encrypted peer {} (wrong PIN, {} attempts left).", client_ip, remaining)
            };
            transfers.emit(TransferEvent::PinAlert { message: msg });
            return Err(err);
        }
    };
    let client_confirm: ConfirmMsg = serde_json::from_slice(&client_confirm_pt)
        .map_err(|_| BeamDropError::Auth("invalid confirm message".into()))?;
    if !ct_eq(&client_confirm.tag, &channel.client_confirm) {
        let (_, _, _) = pairing.record_failed_pin(&client_ip).await;
        return Err(BeamDropError::Auth("PIN confirmation tag mismatch".into()));
    }

    let server_confirm = ConfirmMsg {
        tag: channel.server_confirm,
    };
    let sc_ct = channel.encrypt(&serde_json::to_vec(&server_confirm).unwrap())?;
    write_frame(&mut stream, &sc_ct).await?;

    // Record PIN success and rotate one-time PIN if enabled.
    let rotated = pairing.record_successful_peer_pin(&client_ip).await;
    if rotated {
        let status = pairing.status().await;
        transfers.emit(TransferEvent::PairingUpdated {
            paired_device_count: status.paired_device_count,
        });
    }

    info!("Encrypted E2E peer connected: {} ({})", client_hello.device_name, client_ip);

    // 4. Encrypted manifest + chunk transfer loop
    let init_msg: EncryptedControl = recv_json(&mut stream, &mut channel).await?;
    let EncryptedControl::Init { chunk_size, files } = init_msg else {
        return Err(BeamDropError::Protocol("expected Init message".into()));
    };

    let init_res = transfers
        .init_incoming_transfer(
            client_hello.device_name.clone(),
            client_ip,
            "e2e-x25519-chacha20poly1305".to_string(),
            None,
            Some(chunk_size),
            false,
            files,
        )
        .await?;

    let mut transfer_id = init_res.transfer_id.clone();

    // If receiver requires manual approval, wait up to 120s for approval on host UI.
    if init_res.status == TransferStatus::PendingApproval {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if Instant::now() > deadline {
                let _ = transfers
                    .set_transfer_status(&transfer_id, TransferStatus::Cancelled)
                    .await;
                let _ = send_json(
                    &mut stream,
                    &mut channel,
                    &EncryptedControl::Error {
                        message: "approval timed out".into(),
                    },
                )
                .await;
                return Err(BeamDropError::Cancelled("approval timed out".into()));
            }
            if let Some(rec) = transfers.get_transfer(&transfer_id).await {
                match rec.status {
                    TransferStatus::Active => break,
                    TransferStatus::Rejected | TransferStatus::Cancelled => {
                        let _ = send_json(
                            &mut stream,
                            &mut channel,
                            &EncryptedControl::Error {
                                message: "transfer rejected by receiver".into(),
                            },
                        )
                        .await;
                        return Err(BeamDropError::Cancelled("rejected".into()));
                    }
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    let ack = EncryptedControl::InitAck {
        transfer_id: std::mem::take(&mut transfer_id),
        chunk_size: init_res.chunk_size,
        files: init_res
            .files
            .into_iter()
            .map(|f| PeerFileResume {
                file_id: f.file_id,
                rel_path: f.rel_path,
                received_chunks: f.received_chunks,
            })
            .collect(),
    };
    let active_tid = init_res.transfer_id;
    send_json(&mut stream, &mut channel, &ack).await?;

    loop {
        let ctrl: EncryptedControl = recv_json(&mut stream, &mut channel).await?;
        match ctrl {
            EncryptedControl::Chunk {
                file_id,
                chunk_index,
                chunk_sha256,
            } => {
                let ct = read_frame(&mut stream).await?;
                let chunk_bytes = channel.decrypt(&ct)?;
                transfers
                    .write_chunk(
                        &active_tid,
                        &file_id,
                        chunk_index,
                        &chunk_bytes,
                        Some(&chunk_sha256),
                    )
                    .await?;
            }
            EncryptedControl::FinalizeFile {
                file_id,
                expected_sha256,
            } => {
                match transfers
                    .finalize_file(&active_tid, &file_id, Some(&expected_sha256))
                    .await
                {
                    Ok(done) => {
                        send_json(
                            &mut stream,
                            &mut channel,
                            &EncryptedControl::FileResult {
                                file_id,
                                ok: true,
                                verified_sha256: done.verified_sha256,
                                error: None,
                            },
                        )
                        .await?;
                    }
                    Err(e) => {
                        send_json(
                            &mut stream,
                            &mut channel,
                            &EncryptedControl::FileResult {
                                file_id,
                                ok: false,
                                verified_sha256: None,
                                error: Some(e.to_string()),
                            },
                        )
                        .await?;
                        return Err(e);
                    }
                }
            }
            EncryptedControl::Done => {
                break;
            }
            _ => {
                return Err(BeamDropError::Protocol("unexpected control frame".into()));
            }
        }
    }

    Ok(())
}

/// Send files or entire folders to another BeamDrop node over X25519 + HKDF-SHA256 + ChaCha20-Poly1305.
pub async fn send_encrypted_to_peer<F>(
    opts: PeerSendOptions,
    transfers: Option<Arc<TransferManager>>,
    mut on_progress: F,
) -> Result<PeerSendResult, BeamDropError>
where
    F: FnMut(PeerSendProgress),
{
    let start = Instant::now();
    let pin: String = opts.pin.chars().filter(|c| c.is_ascii_digit()).collect();
    if pin.len() != 6 {
        return Err(BeamDropError::BadRequest("PIN must be exactly 6 digits".into()));
    }

    // Collect files (expanding directories recursively with preserved folder names).
    let mut local_files: Vec<(String, PathBuf, u64, Option<u64>)> = Vec::new();
    for p in &opts.paths {
        let meta = tokio::fs::metadata(p)
            .await
            .map_err(|e| BeamDropError::NotFound(format!("{:?}: {}", p, e)))?;
        if meta.is_file() {
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| BeamDropError::InvalidPath("invalid file name".into()))?
                .to_string();
            let lm = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs());
            local_files.push((name, p.clone(), meta.len(), lm));
        } else if meta.is_dir() {
            let root_name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("folder")
                .to_string();
            for (rel, full) in collect_files_recursive(p)? {
                let fm = tokio::fs::metadata(&full)
                    .await
                    .map_err(|e| BeamDropError::Io(e.to_string()))?;
                let lm = fm
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs());
                local_files.push((
                    format!("{}/{}", root_name, path_to_slash_string(&rel)),
                    full,
                    fm.len(),
                    lm,
                ));
            }
        }
    }

    if local_files.is_empty() {
        return Err(BeamDropError::BadRequest("no files found to send".into()));
    }

    // Compute SHA-256 digests before init so resume key matches content identically.
    let mut init_reqs = Vec::with_capacity(local_files.len());
    let mut digests = Vec::with_capacity(local_files.len());
    let mut total_bytes = 0u64;
    for (idx, (rel, full, size, lm)) in local_files.iter().enumerate() {
        let sha = compute_file_sha256(full).await?;
        total_bytes = total_bytes.saturating_add(*size);
        init_reqs.push(InitFileRequest {
            id: Some(format!("p{}", idx)),
            rel_path: rel.clone(),
            size: *size,
            last_modified: *lm,
            expected_sha256: Some(sha.clone()),
        });
        digests.push(sha);
    }

    // Connect TCP
    let addr = if opts.target_addr.contains(':') {
        opts.target_addr.clone()
    } else {
        format!("{}:{}", opts.target_addr, crate::config::DEFAULT_PEER_PORT)
    };
    let mut stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr))
        .await
        .map_err(|_| BeamDropError::Io(format!("connection to {} timed out", addr)))?
        .map_err(|e| BeamDropError::Io(format!("connect {}: {}", addr, e)))?;

    // 1. Handshake
    stream
        .write_all(PROTOCOL_MAGIC)
        .await
        .map_err(|e| BeamDropError::Io(e.to_string()))?;

    let client_kp = EphemeralKeyPair::generate();
    let client_nonce = client_kp.nonce;
    let client_hello = HelloMsg {
        public_key: client_kp.public,
        nonce: client_kp.nonce,
        device_id: opts.sender_id,
        device_name: opts.sender_name,
    };
    write_frame(&mut stream, &serde_json::to_vec(&client_hello).unwrap()).await?;

    let server_hello_raw = read_frame(&mut stream).await?;
    let server_hello: HelloMsg = serde_json::from_slice(&server_hello_raw)
        .map_err(|e| BeamDropError::Protocol(e.to_string()))?;

    let mut channel = client_kp.derive_channel(
        server_hello.public_key,
        &client_nonce,
        &server_hello.nonce,
        &pin,
        true,
    )?;

    // 2. Mutual encrypted key-confirm tag
    let confirm = ConfirmMsg {
        tag: channel.client_confirm,
    };
    let ct = channel.encrypt(&serde_json::to_vec(&confirm).unwrap())?;
    write_frame(&mut stream, &ct).await?;

    let server_confirm_ct = read_frame(&mut stream).await.map_err(|_| {
        BeamDropError::Auth("Connection rejected — check the 6-digit PIN on the receiver".into())
    })?;
    let server_confirm_pt = channel.decrypt(&server_confirm_ct)?;
    let server_confirm: ConfirmMsg = serde_json::from_slice(&server_confirm_pt)
        .map_err(|_| BeamDropError::Auth("invalid server confirm".into()))?;
    if !ct_eq(&server_confirm.tag, &channel.server_confirm) {
        return Err(BeamDropError::Auth("server PIN confirmation failed".into()));
    }

    // 3. Send Init manifest
    let safe_chunk = opts.chunk_size.clamp(64 * 1024, crate::config::MAX_CHUNK_SIZE);
    send_json(
        &mut stream,
        &mut channel,
        &EncryptedControl::Init {
            chunk_size: safe_chunk,
            files: init_reqs,
        },
    )
    .await?;

    let ack: EncryptedControl = recv_json(&mut stream, &mut channel).await?;
    let (transfer_id, chunk_size, resumes) = match ack {
        EncryptedControl::InitAck {
            transfer_id,
            chunk_size,
            files,
        } => (transfer_id, chunk_size, files),
        EncryptedControl::Error { message } => {
            return Err(BeamDropError::Cancelled(message));
        }
        _ => return Err(BeamDropError::Protocol("expected InitAck".into())),
    };

    let local_tid = if let Some(ref tm) = transfers {
        let pairs = local_files
            .iter()
            .map(|(r, _, s, _)| (r.clone(), *s))
            .collect();
        Some(
            tm.create_outgoing_record(server_hello.device_name.clone(), addr.clone(), pairs)
                .await,
        )
    } else {
        None
    };

    let mut resumed_bytes = 0u64;
    let mut bytes_sent = 0u64;
    let mut chunk_buf = vec![0u8; chunk_size];

    for (idx, (rel, path, size, _)) in local_files.iter().enumerate() {
        let file_id = resumes
            .get(idx)
            .map(|r| r.file_id.clone())
            .unwrap_or_else(|| format!("p{}", idx));
        let received_set: BTreeSet<u64> = resumes
            .get(idx)
            .map(|r| r.received_chunks.iter().copied().collect())
            .unwrap_or_default();

        let total_chunks = if *size == 0 {
            0
        } else {
            size.div_ceil(chunk_size as u64)
        };

        let mut fh = tokio::fs::File::open(path)
            .await
            .map_err(|e| BeamDropError::Io(format!("open {:?}: {}", path, e)))?;

        for chunk_index in 0..total_chunks {
            let offset = chunk_index * chunk_size as u64;
            let expected_len = (size.saturating_sub(offset)).min(chunk_size as u64) as usize;
            if received_set.contains(&chunk_index) {
                resumed_bytes += expected_len as u64;
                bytes_sent += expected_len as u64;
                continue;
            }
            fh.seek(SeekFrom::Start(offset))
                .await
                .map_err(|e| BeamDropError::Io(e.to_string()))?;
            fh.read_exact(&mut chunk_buf[..expected_len])
                .await
                .map_err(|e| BeamDropError::Io(e.to_string()))?;
            let chunk_sha = hex::encode(Sha256::digest(&chunk_buf[..expected_len]));

            send_json(
                &mut stream,
                &mut channel,
                &EncryptedControl::Chunk {
                    file_id: file_id.clone(),
                    chunk_index,
                    chunk_sha256: chunk_sha,
                },
            )
            .await?;

            let ct = channel.encrypt(&chunk_buf[..expected_len])?;
            write_frame(&mut stream, &ct).await?;

            bytes_sent += expected_len as u64;
            let elapsed = start.elapsed().as_secs_f64().max(0.001);
            let speed = (bytes_sent.saturating_sub(resumed_bytes)) as f64 / elapsed;

            if let (Some(tm), Some(ltid)) = (&transfers, &local_tid) {
                tm.update_outgoing_progress(
                    ltid,
                    bytes_sent,
                    speed,
                    TransferStatus::Active,
                    None,
                    false,
                )
                .await;
            }
            on_progress(PeerSendProgress {
                transfer_id: transfer_id.clone(),
                peer_name: server_hello.device_name.clone(),
                current_file: rel.clone(),
                bytes_sent,
                total_bytes,
                speed_bps: speed,
                resumed_bytes,
            });
        }

        send_json(
            &mut stream,
            &mut channel,
            &EncryptedControl::FinalizeFile {
                file_id: file_id.clone(),
                expected_sha256: digests[idx].clone(),
            },
        )
        .await?;

        let result_msg: EncryptedControl = recv_json(&mut stream, &mut channel).await?;
        match result_msg {
            EncryptedControl::FileResult { ok: true, .. } => {}
            EncryptedControl::FileResult {
                ok: false, error, ..
            } => {
                let err_text = error.unwrap_or_else(|| "remote finalization failed".into());
                if let (Some(tm), Some(ltid)) = (&transfers, &local_tid) {
                    tm.update_outgoing_progress(
                        ltid,
                        bytes_sent,
                        0.0,
                        TransferStatus::Failed,
                        Some(err_text.clone()),
                        false,
                    )
                    .await;
                }
                return Err(BeamDropError::Protocol(err_text));
            }
            _ => return Err(BeamDropError::Protocol("expected FileResult".into())),
        }
    }

    send_json(&mut stream, &mut channel, &EncryptedControl::Done).await?;
    let elapsed_secs = start.elapsed().as_secs_f64().max(0.001);
    let avg_speed = (total_bytes.saturating_sub(resumed_bytes)) as f64 / elapsed_secs;
    if let (Some(tm), Some(ltid)) = (&transfers, &local_tid) {
        tm.update_outgoing_progress(
            ltid,
            total_bytes,
            avg_speed,
            TransferStatus::Completed,
            None,
            true,
        )
        .await;
    }

    Ok(PeerSendResult {
        peer_name: server_hello.device_name,
        files_sent: local_files.len(),
        total_bytes,
        resumed_bytes,
        elapsed_secs,
        all_sha256_verified: true,
    })
}

async fn send_json(
    stream: &mut TcpStream,
    channel: &mut EncryptedChannel,
    msg: &EncryptedControl,
) -> Result<(), BeamDropError> {
    let raw = serde_json::to_vec(msg).map_err(|e| BeamDropError::Protocol(e.to_string()))?;
    let ct = channel.encrypt(&raw)?;
    write_frame(stream, &ct).await
}

async fn recv_json(
    stream: &mut TcpStream,
    channel: &mut EncryptedChannel,
) -> Result<EncryptedControl, BeamDropError> {
    let ct = read_frame(stream).await?;
    let pt = channel.decrypt(&ct)?;
    serde_json::from_slice(&pt).map_err(|e| BeamDropError::Protocol(e.to_string()))
}

async fn write_frame(stream: &mut TcpStream, payload: &[u8]) -> Result<(), BeamDropError> {
    if payload.len() > MAX_FRAME_LEN {
        return Err(BeamDropError::Protocol("frame exceeds max limit".into()));
    }
    let len_bytes = (payload.len() as u32).to_be_bytes();
    stream
        .write_all(&len_bytes)
        .await
        .map_err(|e| BeamDropError::Io(e.to_string()))?;
    stream
        .write_all(payload)
        .await
        .map_err(|e| BeamDropError::Io(e.to_string()))?;
    Ok(())
}

async fn read_frame(stream: &mut TcpStream) -> Result<Vec<u8>, BeamDropError> {
    let mut len_bytes = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(60), stream.read_exact(&mut len_bytes))
        .await
        .map_err(|_| BeamDropError::Protocol("frame read timed out".into()))?
        .map_err(|e| BeamDropError::Io(e.to_string()))?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err(BeamDropError::Protocol(format!("invalid frame length {}", len)));
    }
    let mut buf = vec![0u8; len];
    tokio::time::timeout(Duration::from_secs(60), stream.read_exact(&mut buf))
        .await
        .map_err(|_| BeamDropError::Protocol("frame payload read timed out".into()))?
        .map_err(|e| BeamDropError::Io(e.to_string()))?;
    Ok(buf)
}

pub fn is_valid_dir_or_file(p: &Path) -> bool {
    p.exists()
}
