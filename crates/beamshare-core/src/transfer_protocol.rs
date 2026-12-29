use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::BeamshareError;

pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024 + 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferFileSummary {
    pub id: String,
    pub name: String,
    pub rel_path: String,
    pub size: u64,
    pub mime_type: String,
    pub file_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileResumeInfo {
    pub file_id: String,
    pub received_chunks: Vec<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProtocolMessage {
    /// Sent by sender immediately after TLS handshake.
    ConnectionRequest {
        request_id: String,
        sender_id: String,
        sender_name: String,
        sender_platform: String,
        files: Vec<TransferFileSummary>,
        total_bytes: u64,
    },
    /// Sent by receiver ONLY after user taps Accept or Reject (or timeout / hidden).
    ConnectionResponse {
        request_id: String,
        accepted: bool,
        reason: String,
        session_token: Option<String>,
        transfer_id: Option<String>,
        chunk_size: Option<usize>,
        files_resume: Vec<FileResumeInfo>,
    },
    /// Precedes one raw binary chunk frame on the TLS stream.
    FileChunkHeader {
        session_token: String,
        file_id: String,
        chunk_index: u64,
        chunk_len: usize,
        chunk_sha256: String,
    },
    ChunkAck {
        file_id: String,
        chunk_index: u64,
        bytes_received: u64,
    },
    FileComplete {
        session_token: String,
        file_id: String,
        sha256: String,
    },
    FileVerified {
        file_id: String,
        ok: bool,
        sha256: Option<String>,
        saved_path: Option<String>,
        error: Option<String>,
    },
    TransferComplete {
        session_token: String,
    },
    TransferCompleteAck,
    /// Explicit cancellation by either sender or receiver — triggers temp-file cleanup.
    Cancel {
        session_token: Option<String>,
        reason: String,
    },
}

pub async fn write_frame_no_flush<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
) -> Result<(), BeamshareError> {
    if bytes.len() > MAX_FRAME_LEN {
        return Err(BeamshareError::Protocol("frame exceeds max limit".into()));
    }
    let len = (bytes.len() as u32).to_be_bytes();
    writer
        .write_all(&len)
        .await
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    writer
        .write_all(bytes)
        .await
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    Ok(())
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
) -> Result<(), BeamshareError> {
    write_frame_no_flush(writer, bytes).await?;
    writer
        .flush()
        .await
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    Ok(())
}

/// Write a chunk header JSON frame and raw binary chunk frame together with coalesced header framing.
pub async fn write_chunk_packet<W: AsyncWrite + Unpin>(
    writer: &mut W,
    header: &ProtocolMessage,
    chunk: &[u8],
) -> Result<(), BeamshareError> {
    if chunk.len() > MAX_FRAME_LEN {
        return Err(BeamshareError::Protocol("frame exceeds max limit".into()));
    }
    let json = serde_json::to_vec(header).map_err(|e| BeamshareError::Protocol(e.to_string()))?;
    if json.len() > MAX_FRAME_LEN {
        return Err(BeamshareError::Protocol("header exceeds max limit".into()));
    }
    let mut head = Vec::with_capacity(8 + json.len());
    head.extend_from_slice(&(json.len() as u32).to_be_bytes());
    head.extend_from_slice(&json);
    head.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
    writer
        .write_all(&head)
        .await
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    writer
        .write_all(chunk)
        .await
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    writer
        .flush()
        .await
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    Ok(())
}

/// Reads a length-prefixed frame into a caller-provided reusable buffer (avoids per-chunk mmap/zero-fill churn).
pub async fn read_frame_into<R: AsyncRead + Unpin>(
    reader: &mut R,
    timeout: Duration,
    buf: &mut Vec<u8>,
) -> Result<(), BeamshareError> {
    let mut len_buf = [0u8; 4];
    tokio::time::timeout(timeout, reader.read_exact(&mut len_buf))
        .await
        .map_err(|_| BeamshareError::Timeout("connection timed out".into()))?
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err(BeamshareError::Protocol(format!("invalid frame size {len}")));
    }
    buf.clear();
    if buf.capacity() < len {
        buf.reserve(len - buf.capacity());
    }
    // Safe: resize only extends with initialized bytes when growing; reuse existing capacity without page churn.
    buf.resize(len, 0);
    tokio::time::timeout(timeout, reader.read_exact(buf))
        .await
        .map_err(|_| BeamshareError::Timeout("frame read timed out".into()))?
        .map_err(|e| BeamshareError::Io(e.to_string()))?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    timeout: Duration,
) -> Result<Vec<u8>, BeamshareError> {
    let mut buf = Vec::new();
    read_frame_into(reader, timeout, &mut buf).await?;
    Ok(buf)
}

pub async fn send_msg<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &ProtocolMessage,
) -> Result<(), BeamshareError> {
    let json = serde_json::to_vec(msg).map_err(|e| BeamshareError::Protocol(e.to_string()))?;
    write_frame(writer, &json).await
}

pub async fn send_msg_no_flush<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &ProtocolMessage,
) -> Result<(), BeamshareError> {
    let json = serde_json::to_vec(msg).map_err(|e| BeamshareError::Protocol(e.to_string()))?;
    write_frame_no_flush(writer, &json).await
}

pub async fn recv_msg<R: AsyncRead + Unpin>(
    reader: &mut R,
    timeout: Duration,
) -> Result<ProtocolMessage, BeamshareError> {
    let raw = read_frame(reader, timeout).await?;
    serde_json::from_slice(&raw).map_err(|e| BeamshareError::Protocol(e.to_string()))
}
