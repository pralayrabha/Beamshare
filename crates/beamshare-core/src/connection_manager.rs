use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use sha2::{Digest, Sha256};
use socket2::SockRef;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, RwLock, Semaphore};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

use crate::device_discovery::DeviceDiscovery;
use crate::device_identity::DeviceIdentity;
use crate::encryption::{build_tls_client_config, build_tls_server_config};
use crate::file_picker::SelectedFile;
use crate::notification_manager::{BeamshareEvent, IncomingRequestNotice, NotificationManager};
use crate::pairing_manager::PairingManager;
use crate::settings::SettingsStore;
use crate::transfer_manager::{
    now_ms, TransferDirection, TransferFileSnapshot, TransferManager, TransferSnapshot,
    TransferState,
};
use crate::transfer_protocol::{
    read_frame, recv_msg, send_msg, write_chunk_packet, ProtocolMessage, TransferFileSummary,
};
use crate::BeamshareError;

const IN_FLIGHT_WINDOW: usize = 6;
const TCP_BUF_SIZE: usize = 4 * 1024 * 1024; // 4 MiB SO_SNDBUF / SO_RCVBUF

fn tune_tcp_socket(tcp: &TcpStream) {
    let _ = tcp.set_nodelay(true);
    let sock = SockRef::from(tcp);
    let _ = sock.set_send_buffer_size(TCP_BUF_SIZE);
    let _ = sock.set_recv_buffer_size(TCP_BUF_SIZE);
}

/// Coordinates direct TLS 1.3 TCP peer-to-peer connections, receiver approval, cancellation, and streaming transfers.
pub struct ConnectionManager {
    identity: Arc<DeviceIdentity>,
    settings: Arc<SettingsStore>,
    discovery: Arc<DeviceDiscovery>,
    pairing: Arc<PairingManager>,
    transfers: Arc<TransferManager>,
    notifier: NotificationManager,
    active_cancellations: RwLock<HashMap<String, CancellationToken>>,
}

impl ConnectionManager {
    pub fn new(
        identity: Arc<DeviceIdentity>,
        settings: Arc<SettingsStore>,
        discovery: Arc<DeviceDiscovery>,
        pairing: Arc<PairingManager>,
        transfers: Arc<TransferManager>,
        notifier: NotificationManager,
    ) -> Self {
        Self {
            identity,
            settings,
            discovery,
            pairing,
            transfers,
            notifier,
            active_cancellations: RwLock::new(HashMap::new()),
        }
    }

    pub async fn register_cancel(&self, id: &str) -> CancellationToken {
        let tok = CancellationToken::new();
        self.active_cancellations
            .write()
            .await
            .insert(id.to_string(), tok.clone());
        tok
    }

    pub async fn remove_cancel(&self, id: &str) {
        self.active_cancellations.write().await.remove(id);
    }

    /// Cancel an active discovery/connection/transfer by request_id or transfer_id.
    pub async fn cancel(&self, id: &str) -> bool {
        if let Some(tok) = self.active_cancellations.read().await.get(id) {
            tok.cancel();
            return true;
        }
        false
    }

    /// Run the TLS TCP server listener (always gated by `visibility_enabled` + explicit user approval).
    pub async fn serve(
        self: Arc<Self>,
        listener: TcpListener,
        shutdown: CancellationToken,
    ) -> Result<(), BeamshareError> {
        let server_cfg = build_tls_server_config(&self.identity.cert_der, &self.identity.key_der)?;
        let acceptor = TlsAcceptor::from(server_cfg);

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                accepted = listener.accept() => {
                    let (tcp, addr) = match accepted {
                        Ok(v) => v,
                        Err(e) => {
                            warn!("TCP accept error: {e}");
                            continue;
                        }
                    };
                    // Refuse silently if receiver visibility is OFF!
                    if !self.discovery.is_visible().await {
                        drop(tcp);
                        continue;
                    }
                    let me = self.clone();
                    let acc = acceptor.clone();
                    tokio::spawn(async move {
                        if let Err(err) = me.handle_incoming(tcp, addr, acc).await {
                            warn!("incoming peer session from {addr} ended: {err}");
                        }
                    });
                }
            }
        }
        Ok(())
    }

    async fn handle_incoming(
        self: Arc<Self>,
        tcp: TcpStream,
        peer_addr: SocketAddr,
        acceptor: TlsAcceptor,
    ) -> Result<(), BeamshareError> {
        let peer_ip = peer_addr.ip().to_string();
        tune_tcp_socket(&tcp);
        let mut tls = tokio::time::timeout(Duration::from_secs(12), acceptor.accept(tcp))
            .await
            .map_err(|_| BeamshareError::Timeout("TLS handshake timed out".into()))?
            .map_err(|e| BeamshareError::Crypto(format!("TLS accept failed: {e}")))?;

        let msg = recv_msg(&mut tls, Duration::from_secs(15)).await?;
        let ProtocolMessage::ConnectionRequest {
            request_id,
            sender_id,
            sender_name,
            sender_platform,
            files,
            total_bytes,
        } = msg
        else {
            return Err(BeamshareError::Protocol("Expected ConnectionRequest".into()));
        };

        // Re-check visibility right before presenting the prompt.
        if !self.discovery.is_visible().await {
            let _ = send_msg(
                &mut tls,
                &ProtocolMessage::ConnectionResponse {
                    request_id,
                    accepted: false,
                    reason: "Receiver is currently hidden".into(),
                    session_token: None,
                    transfer_id: None,
                    chunk_size: None,
                    files_resume: Vec::new(),
                },
            )
            .await;
            return Ok(());
        }

        if files.is_empty() {
            return Err(BeamshareError::BadRequest("Request contains zero files".into()));
        }

        let cfg = self.settings.get().await;
        let timeout_secs = cfg.request_timeout_secs.clamp(15, 300);

        // Emit IncomingRequest notification and NEVER accept automatically!
        let notice = IncomingRequestNotice {
            request_id: request_id.clone(),
            sender_id: sender_id.clone(),
            sender_name: sender_name.clone(),
            sender_platform,
            sender_ip: peer_ip.clone(),
            total_bytes,
            files: files.clone(),
            expires_in_secs: timeout_secs,
        };
        let approval_rx = self.pairing.register_pending(notice.clone()).await;
        self.notifier
            .emit(BeamshareEvent::IncomingRequest { request: notice });
        self.notifier.notify(
            "Incoming Beamshare request",
            format!("{} wants to send {} file(s)", sender_name, files.len()),
            "info",
        );

        // Wait for explicit Accept / Reject, sender Cancel/disconnect, or timeout.
        let decision = tokio::select! {
            res = tokio::time::timeout(Duration::from_secs(timeout_secs), approval_rx) => {
                match res {
                    Ok(Ok(true)) => Some(true),
                    Ok(Ok(false)) => Some(false),
                    _ => None, // timeout or dropped
                }
            }
            incoming = recv_msg(&mut tls, Duration::from_secs(timeout_secs + 5)) => {
                self.pairing.remove_pending(&request_id).await;
                self.notifier.emit(BeamshareEvent::IncomingRequestCleared {
                    request_id: request_id.clone(),
                    reason: match incoming {
                        Ok(ProtocolMessage::Cancel { reason, .. }) => reason,
                        _ => "Sender disconnected".into(),
                    },
                });
                return Err(BeamshareError::Cancelled("Sender cancelled before acceptance".into()));
            }
        };

        let Some(true) = decision else {
            let reason = match decision {
                Some(false) => "Rejected by receiver".to_string(),
                None => "Connection request timed out".to_string(),
                _ => "Cancelled".to_string(),
            };
            self.pairing.remove_pending(&request_id).await;
            self.notifier.emit(BeamshareEvent::IncomingRequestCleared {
                request_id: request_id.clone(),
                reason: reason.clone(),
            });
            let _ = send_msg(
                &mut tls,
                &ProtocolMessage::ConnectionResponse {
                    request_id,
                    accepted: false,
                    reason,
                    session_token: None,
                    transfer_id: None,
                    chunk_size: None,
                    files_resume: Vec::new(),
                },
            )
            .await;
            return Ok(());
        };

        self.notifier.emit(BeamshareEvent::IncomingRequestCleared {
            request_id: request_id.clone(),
            reason: "Accepted".into(),
        });

        let transfer_id = Uuid::new_v4().to_string();
        let session_token = self
            .pairing
            .issue_session_token(&sender_id, &transfer_id)
            .await;
        let cancel_tok = self.register_cancel(&transfer_id).await;

        let (resume_infos, _resumed_bytes) = self
            .transfers
            .init_receive(
                &transfer_id,
                &sender_id,
                &sender_name,
                &peer_ip,
                &cfg.download_dir,
                cfg.chunk_size,
                &files,
            )
            .await?;

        send_msg(
            &mut tls,
            &ProtocolMessage::ConnectionResponse {
                request_id,
                accepted: true,
                reason: "Accepted".into(),
                session_token: Some(session_token.clone()),
                transfer_id: Some(transfer_id.clone()),
                chunk_size: Some(cfg.chunk_size),
                files_resume: resume_infos,
            },
        )
        .await?;

        info!("Receiver accepted transfer {} from {} ({})", transfer_id, sender_name, peer_ip);

        // Active encrypted receive loop: split TLS stream so reading off the radio overlaps with disk writes.
        enum RecvWork {
            Chunk {
                file_id: String,
                chunk_index: u64,
                chunk_bytes: Vec<u8>,
                chunk_sha256: String,
            },
            FileComplete {
                file_id: String,
                sha256: String,
            },
            TransferComplete,
        }

        let (mut tls_rx, mut tls_tx) = tokio::io::split(tls);
        let (work_tx, mut work_rx) = mpsc::channel::<RecvWork>(IN_FLIGHT_WINDOW);
        let transfers_w = self.transfers.clone();
        let tid_w = transfer_id.clone();
        let cancel_w = cancel_tok.clone();

        let session_tok_w = session_token.clone();
        let writer_task = tokio::spawn(async move {
            while let Some(item) = tokio::select! {
                _ = cancel_w.cancelled() => {
                    let _ = send_msg(
                        &mut tls_tx,
                        &ProtocolMessage::Cancel {
                            session_token: Some(session_tok_w),
                            reason: "Cancelled by receiver".into(),
                        },
                    )
                    .await;
                    return Err(BeamshareError::Cancelled("Cancelled by receiver".into()));
                }
                next = work_rx.recv() => next,
            } {
                match item {
                    RecvWork::Chunk {
                        file_id,
                        chunk_index,
                        chunk_bytes,
                        chunk_sha256,
                    } => {
                        let bytes_received = transfers_w
                            .write_receive_chunk(
                                &tid_w,
                                &file_id,
                                chunk_index,
                                &chunk_bytes,
                                &chunk_sha256,
                            )
                            .await?;
                        send_msg(
                            &mut tls_tx,
                            &ProtocolMessage::ChunkAck {
                                file_id,
                                chunk_index,
                                bytes_received,
                            },
                        )
                        .await?;
                    }
                    RecvWork::FileComplete { file_id, sha256 } => {
                        match transfers_w
                            .finalize_receive_file(&tid_w, &file_id, &sha256)
                            .await
                        {
                            Ok((verified_sha, saved_path)) => {
                                send_msg(
                                    &mut tls_tx,
                                    &ProtocolMessage::FileVerified {
                                        file_id,
                                        ok: true,
                                        sha256: Some(verified_sha),
                                        saved_path: Some(saved_path),
                                        error: None,
                                    },
                                )
                                .await?;
                            }
                            Err(e) => {
                                let _ = send_msg(
                                    &mut tls_tx,
                                    &ProtocolMessage::FileVerified {
                                        file_id,
                                        ok: false,
                                        sha256: None,
                                        saved_path: None,
                                        error: Some(e.to_string()),
                                    },
                                )
                                .await;
                                return Err(e);
                            }
                        }
                    }
                    RecvWork::TransferComplete => {
                        let _ = send_msg(&mut tls_tx, &ProtocolMessage::TransferCompleteAck).await;
                        return Ok(());
                    }
                }
            }
            Ok(())
        });

        let mut explicit_cancel = false;
        let read_result: Result<(), BeamshareError> = async {
            loop {
                let msg = tokio::select! {
                    _ = cancel_tok.cancelled() => {
                        explicit_cancel = true;
                        return Err(BeamshareError::Cancelled("Cancelled by receiver".into()));
                    }
                    m = recv_msg(&mut tls_rx, Duration::from_secs(60)) => m?,
                };

                match msg {
                    ProtocolMessage::FileChunkHeader {
                        session_token: tok,
                        file_id,
                        chunk_index,
                        chunk_len,
                        chunk_sha256,
                    } => {
                        if !self.pairing.verify_session_token(&tok, &transfer_id).await {
                            return Err(BeamshareError::Unauthorized("Invalid session token".into()));
                        }
                        let chunk_bytes = tokio::select! {
                            _ = cancel_tok.cancelled() => {
                                explicit_cancel = true;
                                return Err(BeamshareError::Cancelled("Cancelled by receiver".into()));
                            }
                            b = read_frame(&mut tls_rx, Duration::from_secs(60)) => b?,
                        };
                        if chunk_bytes.len() != chunk_len {
                            return Err(BeamshareError::Protocol("Chunk size mismatch".into()));
                        }
                        if work_tx
                            .send(RecvWork::Chunk {
                                file_id,
                                chunk_index,
                                chunk_bytes,
                                chunk_sha256,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    ProtocolMessage::FileComplete {
                        session_token: tok,
                        file_id,
                        sha256,
                    } => {
                        if !self.pairing.verify_session_token(&tok, &transfer_id).await {
                            return Err(BeamshareError::Unauthorized("Invalid session token".into()));
                        }
                        if work_tx
                            .send(RecvWork::FileComplete { file_id, sha256 })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    ProtocolMessage::TransferComplete { session_token: tok } => {
                        if !self.pairing.verify_session_token(&tok, &transfer_id).await {
                            return Err(BeamshareError::Unauthorized("Invalid session token".into()));
                        }
                        let _ = work_tx.send(RecvWork::TransferComplete).await;
                        break;
                    }
                    ProtocolMessage::Cancel { reason, .. } => {
                        explicit_cancel = true;
                        cancel_tok.cancel();
                        return Err(BeamshareError::Cancelled(reason));
                    }
                    _ => return Err(BeamshareError::Protocol("Unexpected frame".into())),
                }
            }
            Ok(())
        }
        .await;

        drop(work_tx);
        let write_result = match writer_task.await {
            Ok(r) => r,
            Err(e) => Err(BeamshareError::Io(format!("receiver writer task failed: {e}"))),
        };
        let result = match (read_result, write_result) {
            (Err(e), _) => Err(e),
            (Ok(()), Err(e)) => Err(e),
            (Ok(()), Ok(())) => Ok(()),
        };

        self.pairing.revoke_session(&session_token).await;
        self.remove_cancel(&transfer_id).await;

        match result {
            Ok(()) => {
                self.transfers.finish_transfer(&transfer_id).await;
                self.notifier.notify(
                    "Transfer complete",
                    format!("Received {} file(s) from {}", files.len(), sender_name),
                    "success",
                );
                Ok(())
            }
            Err(BeamshareError::Cancelled(reason)) => {
                // Explicit cancel: immediately clean up incomplete temporary files!
                let _ = explicit_cancel;
                self.transfers.cleanup_cancelled_receive(&transfer_id).await;
                self.transfers
                    .mark_terminal(&transfer_id, TransferState::Cancelled, Some(reason.clone()))
                    .await;
                self.notifier.emit(BeamshareEvent::TransferCancelled {
                    transfer_id,
                    direction: "receive".into(),
                    reason: reason.clone(),
                    peer_name: sender_name.clone(),
                });
                self.notifier
                    .notify("Transfer cancelled", format!("{}: {}", sender_name, reason), "warning");
                Err(BeamshareError::Cancelled(reason))
            }
            Err(err) => {
                // Unexpected network drop: keep `.part` + `.state.json` so transfer can safely resume!
                self.transfers.detach_interrupted_receive(&transfer_id).await;
                let msg = format!("Connection interrupted: {err}");
                self.transfers
                    .mark_terminal(&transfer_id, TransferState::Failed, Some(msg.clone()))
                    .await;
                self.notifier.emit(BeamshareEvent::TransferFailed {
                    transfer_id,
                    direction: "receive".into(),
                    error: msg.clone(),
                    peer_name: sender_name.clone(),
                });
                Err(err)
            }
        }
    }

    /// Initiate a direct TLS 1.3 transfer: connect → send request → wait for acceptance → stream chunks → verify SHA-256.
    pub async fn send_files(
        &self,
        transfer_id: String,
        target_ip: String,
        target_port: u16,
        target_name: String,
        expected_fingerprint: Option<String>,
        files: Vec<SelectedFile>,
    ) -> Result<TransferSnapshot, BeamshareError> {
        if files.is_empty() {
            return Err(BeamshareError::BadRequest("Select at least one file".into()));
        }

        let cancel_tok = self.register_cancel(&transfer_id).await;
        let total_bytes: u64 = files.iter().map(|f| f.size).sum();
        let now = now_ms();

        let initial_snap = TransferSnapshot {
            transfer_id: transfer_id.clone(),
            direction: TransferDirection::Send,
            peer_name: target_name.clone(),
            peer_ip: target_ip.clone(),
            state: TransferState::Connecting,
            total_bytes,
            bytes_transferred: 0,
            resumed_bytes: 0,
            speed_bps: 0.0,
            current_file: files[0].name.clone(),
            error: None,
            files: files
                .iter()
                .map(|f| TransferFileSnapshot {
                    file_id: f.id.clone(),
                    name: f.name.clone(),
                    rel_path: f.rel_path.clone(),
                    size: f.size,
                    bytes_transferred: 0,
                    sha256: None,
                    sha256_verified: false,
                    saved_path: None,
                    state: TransferState::Connecting,
                })
                .collect(),
            created_at_ms: now,
            updated_at_ms: now,
        };
        self.transfers.upsert_snapshot(initial_snap, true).await;
        self.notifier.emit(BeamshareEvent::SenderStatus {
            transfer_id: transfer_id.clone(),
            status: "connecting".into(),
            message: format!("Connecting securely to {target_name}…"),
            receiver_name: Some(target_name.clone()),
        });

        let run_result = self
            .execute_send(
                &transfer_id,
                &target_ip,
                target_port,
                &target_name,
                expected_fingerprint,
                &files,
                total_bytes,
                &cancel_tok,
            )
            .await;

        self.remove_cancel(&transfer_id).await;

        match run_result {
            Ok(snap) => Ok(snap),
            Err(BeamshareError::Cancelled(reason)) => {
                self.transfers
                    .mark_terminal(&transfer_id, TransferState::Cancelled, Some(reason.clone()))
                    .await;
                self.notifier.emit(BeamshareEvent::TransferCancelled {
                    transfer_id,
                    direction: "send".into(),
                    reason,
                    peer_name: target_name,
                });
                Err(BeamshareError::Cancelled("Transfer cancelled".into()))
            }
            Err(BeamshareError::Rejected(reason)) => {
                self.transfers
                    .mark_terminal(&transfer_id, TransferState::Rejected, Some(reason.clone()))
                    .await;
                self.notifier.emit(BeamshareEvent::SenderStatus {
                    transfer_id,
                    status: "rejected".into(),
                    message: reason.clone(),
                    receiver_name: Some(target_name),
                });
                Err(BeamshareError::Rejected(reason))
            }
            Err(err) => {
                let msg = err.to_string();
                self.transfers
                    .mark_terminal(&transfer_id, TransferState::Failed, Some(msg.clone()))
                    .await;
                self.notifier.emit(BeamshareEvent::TransferFailed {
                    transfer_id,
                    direction: "send".into(),
                    error: msg,
                    peer_name: target_name,
                });
                Err(err)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_send(
        &self,
        transfer_id: &str,
        target_ip: &str,
        target_port: u16,
        target_name: &str,
        expected_fingerprint: Option<String>,
        files: &[SelectedFile],
        total_bytes: u64,
        cancel_tok: &CancellationToken,
    ) -> Result<TransferSnapshot, BeamshareError> {
        let addr = format!("{}:{}", target_ip, target_port);
        let tcp = tokio::select! {
            _ = cancel_tok.cancelled() => return Err(BeamshareError::Cancelled("Cancelled by sender".into())),
            res = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr)) => {
                res.map_err(|_| BeamshareError::Timeout(format!("Could not reach {target_name} ({addr})")))?
                   .map_err(|e| BeamshareError::Io(format!("Connection failed: {e}")))?
            }
        };
        tune_tcp_socket(&tcp);

        let tls_cfg = build_tls_client_config(expected_fingerprint)?;
        let connector = TlsConnector::from(tls_cfg);
        let server_name = ServerName::try_from("beamshare.local".to_string())
            .map_err(|e| BeamshareError::Crypto(e.to_string()))?;
        let mut tls = tokio::select! {
            _ = cancel_tok.cancelled() => return Err(BeamshareError::Cancelled("Cancelled by sender".into())),
            res = tokio::time::timeout(Duration::from_secs(10), connector.connect(server_name, tcp)) => {
                res.map_err(|_| BeamshareError::Timeout("TLS handshake timed out".into()))?
                   .map_err(|e| BeamshareError::Crypto(format!("TLS verification failed: {e}")))?
            }
        };

        let cfg = self.settings.get().await;
        let request_id = Uuid::new_v4().to_string();
        let summaries: Vec<TransferFileSummary> = files
            .iter()
            .map(|f| TransferFileSummary {
                id: f.id.clone(),
                name: f.name.clone(),
                rel_path: f.rel_path.clone(),
                size: f.size,
                mime_type: f.mime_type.clone(),
                file_type: f.file_type.clone(),
            })
            .collect();

        send_msg(
            &mut tls,
            &ProtocolMessage::ConnectionRequest {
                request_id: request_id.clone(),
                sender_id: self.identity.device_id.clone(),
                sender_name: cfg.device_name.clone(),
                sender_platform: self.identity.platform.clone(),
                files: summaries,
                total_bytes,
            },
        )
        .await?;

        // Update state -> waiting for receiver approval!
        self.transfers
            .update_progress(
                transfer_id,
                &files[0].name,
                0,
                0.0,
                TransferState::WaitingApproval,
            )
            .await;
        self.notifier.emit(BeamshareEvent::SenderStatus {
            transfer_id: transfer_id.to_string(),
            status: "waiting_approval".into(),
            message: format!("Waiting for {target_name} to accept…"),
            receiver_name: Some(target_name.to_string()),
        });

        let wait_secs = cfg.request_timeout_secs.clamp(15, 300) + 10;
        let response = tokio::select! {
            _ = cancel_tok.cancelled() => {
                let _ = send_msg(
                    &mut tls,
                    &ProtocolMessage::Cancel {
                        session_token: None,
                        reason: "Cancelled by sender".into(),
                    },
                ).await;
                return Err(BeamshareError::Cancelled("Cancelled by sender".into()));
            }
            r = recv_msg(&mut tls, Duration::from_secs(wait_secs)) => r?,
        };

        let ProtocolMessage::ConnectionResponse {
            accepted,
            reason,
            session_token,
            chunk_size,
            files_resume,
            ..
        } = response
        else {
            return Err(BeamshareError::Protocol("Expected ConnectionResponse".into()));
        };

        if !accepted {
            return Err(BeamshareError::Rejected(reason));
        }

        let session_token =
            session_token.ok_or_else(|| BeamshareError::Protocol("Missing session token".into()))?;
        let chunk_size = chunk_size.unwrap_or(cfg.chunk_size).clamp(64 * 1024, 16 * 1024 * 1024);

        self.notifier.emit(BeamshareEvent::SenderStatus {
            transfer_id: transfer_id.to_string(),
            status: "transferring".into(),
            message: format!("Transferring to {target_name}…"),
            receiver_name: Some(target_name.to_string()),
        });

        // Full-duplex pipelined TLS streaming: reader drains ChunkAcks while writer keeps the pipe full!
        let (mut tls_rx, mut tls_tx) = tokio::io::split(tls);
        let sem = Arc::new(Semaphore::new(IN_FLIGHT_WINDOW));
        let sem_r = sem.clone();
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Result<ProtocolMessage, BeamshareError>>(16);
        let cancel_r = cancel_tok.clone();
        let reader_failed = CancellationToken::new();
        let reader_failed_r = reader_failed.clone();

        let ack_reader = tokio::spawn(async move {
            loop {
                let msg = tokio::select! {
                    _ = cancel_r.cancelled() => return,
                    m = recv_msg(&mut tls_rx, Duration::from_secs(120)) => match m {
                        Ok(msg) => msg,
                        Err(_) => {
                            let _ = ctrl_tx
                                .send(Err(BeamshareError::Io(
                                    "Receiver disconnected during transfer".into(),
                                )))
                                .await;
                            reader_failed_r.cancel();
                            return;
                        }
                    },
                };

                match msg {
                    ProtocolMessage::ChunkAck { .. } => {
                        sem_r.add_permits(1);
                    }
                    ProtocolMessage::Cancel { reason, .. } => {
                        let _ = ctrl_tx.send(Err(BeamshareError::Cancelled(reason))).await;
                        reader_failed_r.cancel();
                        return;
                    }
                    ProtocolMessage::TransferCompleteAck => {
                        let _ = ctrl_tx.send(Ok(ProtocolMessage::TransferCompleteAck)).await;
                        return;
                    }
                    other => {
                        if ctrl_tx.send(Ok(other)).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });

        let start = Instant::now();
        let mut bytes_sent = 0u64;
        let mut resumed_bytes = 0u64;
        let mut buf = vec![0u8; chunk_size];

        let send_res: Result<(), BeamshareError> = async {
            for f in files {
                let path = PathBuf::from(&f.disk_path);
                let received_set: BTreeSet<u64> = files_resume
                    .iter()
                    .find(|r| r.file_id == f.id)
                    .map(|r| r.received_chunks.iter().copied().collect())
                    .unwrap_or_default();

                let total_chunks = if f.size == 0 {
                    0
                } else {
                    f.size.div_ceil(chunk_size as u64)
                };
                let mut file_hasher = Sha256::new();
                let mut src_file = tokio::fs::File::open(&path)
                    .await
                    .map_err(|e| BeamshareError::Io(format!("open {:?}: {}", path, e)))?;

                for chunk_index in 0..total_chunks {
                    let offset = chunk_index * chunk_size as u64;
                    let chunk_len = f.size.saturating_sub(offset).min(chunk_size as u64) as usize;
                    let slice = &mut buf[..chunk_len];
                    src_file
                        .read_exact(slice)
                        .await
                        .map_err(|e| BeamshareError::Io(format!("read {:?}: {}", path, e)))?;
                    file_hasher.update(&*slice);

                    if received_set.contains(&chunk_index) {
                        resumed_bytes += chunk_len as u64;
                        bytes_sent += chunk_len as u64;
                        continue;
                    }

                    // Acquire in-flight window credit (or react immediately to cancel / disconnect).
                    let permit = tokio::select! {
                        _ = cancel_tok.cancelled() => {
                            let _ = send_msg(
                                &mut tls_tx,
                                &ProtocolMessage::Cancel {
                                    session_token: Some(session_token.clone()),
                                    reason: "Cancelled by sender".into(),
                                },
                            ).await;
                            return Err(BeamshareError::Cancelled("Cancelled by sender".into()));
                        }
                        _ = reader_failed.cancelled() => {
                            return match ctrl_rx.try_recv() {
                                Ok(Err(e)) => Err(e),
                                _ => Err(BeamshareError::Io("Receiver disconnected during transfer".into())),
                            };
                        }
                        p = sem.clone().acquire_owned() => p.map_err(|_| BeamshareError::Io("Window closed".into()))?,
                    };
                    // Permit is released asynchronously by `ack_reader` when the matching `ChunkAck` arrives.
                    permit.forget();

                    let header = ProtocolMessage::FileChunkHeader {
                        session_token: session_token.clone(),
                        file_id: f.id.clone(),
                        chunk_index,
                        chunk_len,
                        chunk_sha256: String::new(), // TLS 1.3 AEAD + full-file SHA-256 verify integrity
                    };
                    if let Err(err) = write_chunk_packet(&mut tls_tx, &header, slice).await {
                        if reader_failed.is_cancelled() {
                            return match ctrl_rx.try_recv() {
                                Ok(Err(e)) => Err(e),
                                _ => Err(err),
                            };
                        }
                        return Err(err);
                    }

                    bytes_sent += chunk_len as u64;
                    let elapsed = start.elapsed().as_secs_f64().max(0.05);
                    let speed = bytes_sent.saturating_sub(resumed_bytes) as f64 / elapsed;
                    self.transfers
                        .update_progress(
                            transfer_id,
                            &f.name,
                            bytes_sent,
                            speed,
                            TransferState::Transferring,
                        )
                        .await;
                }

                drop(src_file);
                let full_sha = hex::encode(file_hasher.finalize());
                send_msg(
                    &mut tls_tx,
                    &ProtocolMessage::FileComplete {
                        session_token: session_token.clone(),
                        file_id: f.id.clone(),
                        sha256: full_sha,
                    },
                )
                .await?;

                let verified_msg = tokio::select! {
                    _ = cancel_tok.cancelled() => {
                        let _ = send_msg(
                            &mut tls_tx,
                            &ProtocolMessage::Cancel {
                                session_token: Some(session_token.clone()),
                                reason: "Cancelled by sender".into(),
                            },
                        ).await;
                        return Err(BeamshareError::Cancelled("Cancelled by sender".into()));
                    }
                    m = tokio::time::timeout(Duration::from_secs(120), ctrl_rx.recv()) => {
                        match m {
                            Ok(Some(res)) => res?,
                            Ok(None) => return Err(BeamshareError::Io("Receiver disconnected during verification".into())),
                            Err(_) => return Err(BeamshareError::Timeout("Timed out waiting for file verification".into())),
                        }
                    }
                };

                match verified_msg {
                    ProtocolMessage::FileVerified {
                        ok: true,
                        sha256,
                        saved_path,
                        ..
                    } => {
                        self.transfers
                            .mark_file_done(transfer_id, &f.id, sha256, true, saved_path)
                            .await;
                    }
                    ProtocolMessage::FileVerified {
                        ok: false, error, ..
                    } => {
                        return Err(BeamshareError::Protocol(
                            error.unwrap_or_else(|| "SHA-256 verification failed on receiver".into()),
                        ));
                    }
                    _ => return Err(BeamshareError::Protocol("Expected FileVerified".into())),
                }
            }

            send_msg(
                &mut tls_tx,
                &ProtocolMessage::TransferComplete {
                    session_token: session_token.clone(),
                },
            )
            .await?;
            let _ = tokio::time::timeout(Duration::from_secs(15), ctrl_rx.recv()).await;
            Ok(())
        }
        .await;

        ack_reader.abort();
        let _ = ack_reader.await;
        send_res?;

        let done = self
            .transfers
            .finish_transfer(transfer_id)
            .await
            .ok_or_else(|| BeamshareError::NotFound("transfer missing".into()))?;
        self.notifier.notify(
            "Files sent!",
            format!("Sent {} file(s) to {}", files.len(), target_name),
            "success",
        );
        Ok(done)
    }
}
