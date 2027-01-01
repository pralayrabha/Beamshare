//! Temporary, read-only, anonymous passive-mode FTP server for PC Direct Transfer.
//!
//! Designed specifically for native **Windows 10/11 File Explorer** address bar support:
//! pasting `ftp://<ip>:<port>/` into File Explorer opens the share directly inside Explorer
//! instead of launching the default web browser (which happens with `http://` URLs).
//!
//! Reuses `WebDavState` from [`crate::webdav`] so Files (`content://`), Folder (local FS or SAF tree),
//! and Entire Storage (`/storage/emulated/0`) share identical path-traversal/symlink guards,
//! detached SAF file descriptor opening, live transfer metrics, session TTL, and host history events.

use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::webdav::{
    is_allowed_local_ip, list_dir, open_entry_file, resolve_entry, DavEntry, WebDavState,
};

const POOL_SLOTS: usize = 4;
const MAX_CMD_LINE_BYTES: usize = 8 * 1024;
const DATA_ACCEPT_TIMEOUT: Duration = Duration::from_secs(30);

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Spawns the passive-mode read-only FTP accept loop on the provided bound listener.
pub fn spawn_ftp_server(listener: TcpListener, state: WebDavState) {
    let shutdown = state.shutdown.clone();
    let bind_addr = listener.local_addr().ok();
    info!("PC Direct Transfer FTP server listening on ftp://{}/", bind_addr.map(|a| a.to_string()).unwrap_or_default());

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, peer)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        continue;
                    };
                    if !is_allowed_local_ip(peer.ip()) {
                        warn!("FTP rejected non-local peer {peer}");
                        let mut s = stream;
                        let _ = s.write_all(b"530 Local network access only.\r\n").await;
                        let _ = s.shutdown().await;
                        continue;
                    }
                    let _ = stream.set_nodelay(true);
                    let st = state.clone();
                    tokio::spawn(async move {
                        handle_ftp_session(stream, peer, st).await;
                    });
                }
            }
        }
    });
}

async fn send_reply(writer: &mut tokio::net::tcp::OwnedWriteHalf, code: u16, msg: &str) -> std::io::Result<()> {
    let line = format!("{code} {msg}\r\n");
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await
}

async fn read_line_bounded<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> std::io::Result<Option<String>> {
    buf.clear();
    let mut total = 0usize;
    loop {
        let avail = reader.fill_buf().await?;
        if avail.is_empty() {
            if total == 0 {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if total + take <= MAX_CMD_LINE_BYTES {
                buf.extend_from_slice(&avail[..take]);
            }
            reader.consume(take);
            break;
        } else {
            let len = avail.len();
            if total + len > MAX_CMD_LINE_BYTES {
                reader.consume(len);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "Command line too long",
                ));
            }
            buf.extend_from_slice(avail);
            total += len;
            reader.consume(len);
        }
    }
    let s = String::from_utf8_lossy(buf)
        .trim_end_matches(&['\r', '\n'][..])
        .to_string();
    Ok(Some(s))
}

async fn handle_ftp_session(stream: TcpStream, peer: SocketAddr, state: WebDavState) {
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::with_capacity(256);

    let peer_ip = peer.ip().to_string();
    let bind_ip: IpAddr = state.bind_ip.parse().unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));

    if send_reply(&mut writer, 220, "X-Share Read-Only FTP Ready").await.is_err() {
        return;
    }

    let mut logged_in = false;
    let mut cwd = String::new(); // relative POSIX path, "" == "/"
    let mut pasv_listener: Option<TcpListener> = None;
    let mut rest_offset: u64 = 0;

    loop {
        let maybe_line = tokio::select! {
            _ = state.shutdown.cancelled() => {
                let _ = send_reply(&mut writer, 421, "Session ended.").await;
                break;
            }
            res = read_line_bounded(&mut reader, &mut line_buf) => {
                match res {
                    Ok(opt) => opt,
                    Err(_) => break,
                }
            }
        };

        let Some(raw_line) = maybe_line else {
            break;
        };
        if raw_line.is_empty() {
            continue;
        }
        // Reject embedded control/null characters to prevent command injection.
        if raw_line.bytes().any(|b| b == 0) {
            let _ = send_reply(&mut writer, 500, "Invalid command.").await;
            continue;
        }

        let (cmd, arg) = match raw_line.split_once(' ') {
            Some((c, a)) => (c.trim().to_ascii_uppercase(), a.to_string()),
            None => (raw_line.trim().to_ascii_uppercase(), String::new()),
        };

        match cmd.as_str() {
            "USER" => {
                let _ = send_reply(&mut writer, 331, "Anonymous login ok, send any password.").await;
            }
            "PASS" => {
                logged_in = true;
                state.record_ftp_client_connected(&peer_ip);
                let _ = send_reply(&mut writer, 230, "Logged in (read-only share).").await;
            }
            "QUIT" => {
                let _ = send_reply(&mut writer, 221, "Goodbye.").await;
                break;
            }
            "SYST" => {
                let _ = send_reply(&mut writer, 215, "UNIX Type: L8").await;
            }
            "FEAT" => {
                let feat = "211-Features:\r\n UTF8\r\n SIZE\r\n MDTM\r\n PASV\r\n EPSV\r\n REST STREAM\r\n MLST type*;size*;modify*;\r\n211 End\r\n";
                if writer.write_all(feat.as_bytes()).await.is_err() {
                    break;
                }
                let _ = writer.flush().await;
            }
            "OPTS" => {
                let upper = arg.trim().to_ascii_uppercase();
                if upper == "UTF8 ON" || upper == "UTF8" {
                    let _ = send_reply(&mut writer, 200, "UTF8 set to on.").await;
                } else {
                    let _ = send_reply(&mut writer, 200, "OK.").await;
                }
            }
            "NOOP" => {
                let _ = send_reply(&mut writer, 200, "OK.").await;
            }
            "TYPE" => {
                let t = arg.trim().to_ascii_uppercase();
                if t == "I" || t == "L 8" || t == "A" || t == "A N" {
                    let _ = send_reply(&mut writer, 200, &format!("Type set to {t}.")).await;
                } else {
                    let _ = send_reply(&mut writer, 504, "Unsupported type.").await;
                }
            }
            "STRU" => {
                if arg.trim().eq_ignore_ascii_case("F") {
                    let _ = send_reply(&mut writer, 200, "Structure set to F.").await;
                } else {
                    let _ = send_reply(&mut writer, 504, "Only file structure supported.").await;
                }
            }
            "MODE" => {
                if arg.trim().eq_ignore_ascii_case("S") {
                    let _ = send_reply(&mut writer, 200, "Mode set to S.").await;
                } else {
                    let _ = send_reply(&mut writer, 504, "Only stream mode supported.").await;
                }
            }
            "ABOR" => {
                pasv_listener = None;
                rest_offset = 0;
                let _ = send_reply(&mut writer, 226, "Abort successful.").await;
            }
            "AUTH" => {
                let _ = send_reply(&mut writer, 502, "Plain local-network FTP only.").await;
            }
            // Reject mutating verbs strictly (read-only share!).
            "STOR" | "STOU" | "APPE" | "DELE" | "MKD" | "XMKD" | "RMD" | "XRMD" | "RNFR"
            | "RNTO" | "ALLO" | "SITE" => {
                let _ = send_reply(&mut writer, 550, "Read-only share.").await;
            }
            _ => {
                if !logged_in {
                    // Windows Explorer always sends USER/PASS first, but guard just in case.
                    let _ = send_reply(&mut writer, 530, "Please log in with USER and PASS.").await;
                    continue;
                }
                state.record_ftp_client_connected(&peer_ip);

                match cmd.as_str() {
                    "PWD" | "XPWD" => {
                        let shown = if cwd.is_empty() {
                            "/".to_string()
                        } else {
                            format!("/{}", cwd.replace('"', "\"\""))
                        };
                        let _ = send_reply(&mut writer, 257, &format!("\"{shown}\" is current directory.")).await;
                    }
                    "CWD" | "XCWD" => {
                        let Some(next) = normalize_ftp_path(&cwd, &arg) else {
                            let _ = send_reply(&mut writer, 550, "Invalid directory path.").await;
                            continue;
                        };
                        match resolve_entry(&state, &next).await {
                            Ok(Some(e)) if e.is_dir => {
                                cwd = next;
                                let _ = send_reply(&mut writer, 250, "Directory changed.").await;
                            }
                            Ok(_) => {
                                let _ = send_reply(&mut writer, 550, "Directory not found.").await;
                            }
                            Err(_) => {
                                let _ = send_reply(&mut writer, 550, "Access denied.").await;
                            }
                        }
                    }
                    "CDUP" | "XCUP" => {
                        cwd = match cwd.rsplit_once('/') {
                            Some((parent, _)) => parent.to_string(),
                            None => String::new(),
                        };
                        let _ = send_reply(&mut writer, 250, "Directory changed.").await;
                    }
                    "PASV" => {
                        match TcpListener::bind(SocketAddr::new(bind_ip, 0)).await {
                            Ok(l) => {
                                let port = l.local_addr().map(|a| a.port()).unwrap_or(0);
                                let v4 = match bind_ip {
                                    IpAddr::V4(v) => v,
                                    IpAddr::V6(v) => v.to_ipv4_mapped().unwrap_or(std::net::Ipv4Addr::LOCALHOST),
                                };
                                let o = v4.octets();
                                let p1 = (port >> 8) as u8;
                                let p2 = (port & 0xff) as u8;
                                pasv_listener = Some(l);
                                let _ = send_reply(
                                    &mut writer,
                                    227,
                                    &format!("Entering Passive Mode ({},{},{},{},{},{}).", o[0], o[1], o[2], o[3], p1, p2),
                                ).await;
                            }
                            Err(e) => {
                                let _ = send_reply(&mut writer, 425, &format!("Cannot open passive socket: {e}")).await;
                            }
                        }
                    }
                    "EPSV" => {
                        match TcpListener::bind(SocketAddr::new(bind_ip, 0)).await {
                            Ok(l) => {
                                let port = l.local_addr().map(|a| a.port()).unwrap_or(0);
                                pasv_listener = Some(l);
                                let _ = send_reply(
                                    &mut writer,
                                    229,
                                    &format!("Entering Extended Passive Mode (|||{port}|)."),
                                ).await;
                            }
                            Err(e) => {
                                let _ = send_reply(&mut writer, 425, &format!("Cannot open passive socket: {e}")).await;
                            }
                        }
                    }
                    "REST" => {
                        match arg.trim().parse::<u64>() {
                            Ok(off) => {
                                rest_offset = off;
                                let _ = send_reply(&mut writer, 350, &format!("Restarting at {off}.")).await;
                            }
                            Err(_) => {
                                let _ = send_reply(&mut writer, 501, "Invalid restart offset.").await;
                            }
                        }
                    }
                    "SIZE" => {
                        let Some(rel) = normalize_ftp_path(&cwd, &arg) else {
                            let _ = send_reply(&mut writer, 550, "Invalid path.").await;
                            continue;
                        };
                        match resolve_entry(&state, &rel).await {
                            Ok(Some(e)) if !e.is_dir => {
                                let _ = send_reply(&mut writer, 213, &e.size.to_string()).await;
                            }
                            _ => {
                                let _ = send_reply(&mut writer, 550, "File not found.").await;
                            }
                        }
                    }
                    "MDTM" => {
                        let Some(rel) = normalize_ftp_path(&cwd, &arg) else {
                            let _ = send_reply(&mut writer, 550, "Invalid path.").await;
                            continue;
                        };
                        match resolve_entry(&state, &rel).await {
                            Ok(Some(e)) => {
                                let _ = send_reply(&mut writer, 213, &format_mdtm(e.modified_unix)).await;
                            }
                            _ => {
                                let _ = send_reply(&mut writer, 550, "File not found.").await;
                            }
                        }
                    }
                    "MLST" => {
                        let Some(rel) = normalize_ftp_path(&cwd, &arg) else {
                            let _ = send_reply(&mut writer, 550, "Invalid path.").await;
                            continue;
                        };
                        match resolve_entry(&state, &rel).await {
                            Ok(Some(e)) => {
                                let line = format_mlst_entry(&e, true);
                                let resp = format!("250-Listing\r\n {line}250 End\r\n");
                                if writer.write_all(resp.as_bytes()).await.is_err() {
                                    break;
                                }
                                let _ = writer.flush().await;
                            }
                            _ => {
                                let _ = send_reply(&mut writer, 550, "Not found.").await;
                            }
                        }
                    }
                    "LIST" | "NLST" | "MLSD" => {
                        let target_arg = if cmd == "LIST" {
                            strip_list_flags(&arg)
                        } else {
                            arg.as_str()
                        };
                        let Some(rel) = normalize_ftp_path(&cwd, target_arg) else {
                            let _ = send_reply(&mut writer, 550, "Invalid path.").await;
                            continue;
                        };
                        let Some(listener) = pasv_listener.take() else {
                            let _ = send_reply(&mut writer, 425, "Use PASV or EPSV first.").await;
                            continue;
                        };
                        let entries = match list_dir(&state, &rel).await {
                            Ok(list) => list,
                            Err(_) => {
                                // Check if caller asked LIST on a single file.
                                match resolve_entry(&state, &rel).await {
                                    Ok(Some(e)) if !e.is_dir => vec![e],
                                    _ => {
                                        let _ = send_reply(&mut writer, 550, "Directory not found.").await;
                                        continue;
                                    }
                                }
                            }
                        };
                        let _ = send_reply(&mut writer, 150, "Opening data connection for directory listing.").await;
                        let Some(mut data) = accept_passive(listener, &state.shutdown).await else {
                            let _ = send_reply(&mut writer, 425, "Data connection failed.").await;
                            continue;
                        };
                        let now_secs = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        let mut payload = String::with_capacity(entries.len() * 80);
                        for e in &entries {
                            match cmd.as_str() {
                                "MLSD" => payload.push_str(&format_mlst_entry(e, false)),
                                "NLST" => {
                                    payload.push_str(&e.name);
                                    payload.push_str("\r\n");
                                }
                                _ => payload.push_str(&format_unix_list_entry(e, now_secs)),
                            }
                        }
                        let write_ok = data.write_all(payload.as_bytes()).await.is_ok();
                        let _ = data.shutdown().await;
                        if write_ok {
                            let _ = send_reply(&mut writer, 226, "Directory send OK.").await;
                        } else {
                            let _ = send_reply(&mut writer, 426, "Connection closed; listing aborted.").await;
                        }
                    }
                    "RETR" => {
                        let start = rest_offset;
                        rest_offset = 0;
                        let Some(rel) = normalize_ftp_path(&cwd, &arg) else {
                            let _ = send_reply(&mut writer, 550, "Invalid path.").await;
                            continue;
                        };
                        let Some(listener) = pasv_listener.take() else {
                            let _ = send_reply(&mut writer, 425, "Use PASV or EPSV first.").await;
                            continue;
                        };
                        let entry = match resolve_entry(&state, &rel).await {
                            Ok(Some(e)) if !e.is_dir => e,
                            _ => {
                                let _ = send_reply(&mut writer, 550, "File not found.").await;
                                continue;
                            }
                        };
                        if start > entry.size {
                            let _ = send_reply(&mut writer, 554, "Invalid restart offset.").await;
                            continue;
                        }
                        let _ = send_reply(&mut writer, 150, &format!("Opening binary mode data connection for {} ({} bytes).", entry.name, entry.size)).await;
                        let Some(mut data) = accept_passive(listener, &state.shutdown).await else {
                            let _ = send_reply(&mut writer, 425, "Data connection failed.").await;
                            continue;
                        };
                        if stream_ftp_file(&state, &entry, start, &mut data, &peer_ip).await {
                            let _ = data.shutdown().await;
                            let _ = send_reply(&mut writer, 226, "Transfer complete.").await;
                        } else {
                            let _ = data.shutdown().await;
                            let _ = send_reply(&mut writer, 426, "Transfer aborted.").await;
                        }
                    }
                    "PORT" | "EPRT" => {
                        let _ = send_reply(&mut writer, 502, "Use passive mode (PASV or EPSV).").await;
                    }
                    _ => {
                        let _ = send_reply(&mut writer, 502, "Command not implemented.").await;
                    }
                }
            }
        }
    }
}

async fn accept_passive(listener: TcpListener, shutdown: &CancellationToken) -> Option<TcpStream> {
    let accepted = tokio::select! {
        _ = shutdown.cancelled() => return None,
        res = tokio::time::timeout(DATA_ACCEPT_TIMEOUT, listener.accept()) => res,
    };
    let Ok(Ok((stream, peer))) = accepted else {
        return None;
    };
    if !is_allowed_local_ip(peer.ip()) {
        return None;
    }
    let _ = stream.set_nodelay(true);
    let sock = socket2::SockRef::from(&stream);
    let _ = sock.set_send_buffer_size(4 * 1024 * 1024);
    let _ = sock.set_recv_buffer_size(2 * 1024 * 1024);
    Some(stream)
}

async fn stream_ftp_file(
    state: &WebDavState,
    entry: &DavEntry,
    start: u64,
    data: &mut TcpStream,
    peer_ip: &str,
) -> bool {
    let len = entry.size.saturating_sub(start);
    if len == 0 {
        state.mark_file_completed(&entry.id);
        state.record_history(
            "download",
            &entry.name,
            &format!("Windows PC ({peer_ip})"),
            entry.size,
            &format!("PC Direct (FTP) • /{}", entry.rel_path),
        );
        return true;
    }

    let mut file = match open_entry_file(state, entry).await {
        Ok(f) => f,
        Err(e) => {
            state.record_error(&e);
            return false;
        }
    };

    state.record_stream_start(&entry.name, start, entry.size);
    let buf_size = state.buffer_size_bytes;
    let (chunk_tx, mut chunk_rx) = mpsc::channel::<Result<Vec<u8>, std::io::Error>>(POOL_SLOTS);
    let (free_tx, free_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(POOL_SLOTS);
    for _ in 0..POOL_SLOTS {
        let _ = free_tx.send(vec![0u8; buf_size]);
    }

    let shutdown = state.shutdown.clone();
    let st_reader = state.clone();
    let free_tx_reader = free_tx.clone();
    let reader_task = tokio::task::spawn_blocking(move || -> bool {
        if let Err(e) = file.seek(SeekFrom::Start(start)) {
            st_reader.record_error(&format!("Seek failed: {e}"));
            let _ = chunk_tx.blocking_send(Err(e));
            return false;
        }
        let mut remaining = len;
        let mut streamed = 0u64;
        while remaining > 0 {
            if shutdown.is_cancelled() || chunk_tx.is_closed() {
                return false;
            }
            let mut buf = loop {
                if shutdown.is_cancelled() || chunk_tx.is_closed() {
                    return false;
                }
                match free_rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(b) => break b,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
                }
            };
            let to_read = (buf.len() as u64).min(remaining) as usize;
            let n = match file.read(&mut buf[..to_read]) {
                Ok(0) => {
                    let _ = free_tx_reader.try_send(buf);
                    return true;
                }
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                    let _ = free_tx_reader.try_send(buf);
                    continue;
                }
                Err(e) => {
                    let _ = free_tx_reader.try_send(buf);
                    st_reader.record_error(&format!("Read error: {e}"));
                    let _ = chunk_tx.blocking_send(Err(e));
                    return false;
                }
            };
            remaining -= n as u64;
            streamed = streamed.saturating_add(n as u64);
            st_reader.record_stream_progress(n as u64, start.saturating_add(streamed));
            buf.truncate(n);
            if chunk_tx.blocking_send(Ok(buf)).is_err() {
                return false;
            }
        }
        true
    });

    let mut write_ok = true;
    while let Some(item) = chunk_rx.recv().await {
        match item {
            Ok(mut chunk) => {
                let res = tokio::select! {
                    _ = state.shutdown.cancelled() => {
                        write_ok = false;
                        break;
                    }
                    r = data.write_all(&chunk) => r,
                };
                chunk.resize(buf_size, 0);
                let _ = free_tx.try_send(chunk);
                if res.is_err() {
                    write_ok = false;
                    break;
                }
            }
            Err(_) => {
                write_ok = false;
                break;
            }
        }
    }
    drop(chunk_rx);
    let read_ok = reader_task.await.unwrap_or(false);
    state.record_stream_end();

    let completed = write_ok && read_ok && !state.shutdown.is_cancelled();
    if completed {
        state.mark_file_completed(&entry.id);
        state.record_history(
            "download",
            &entry.name,
            &format!("Windows PC ({peer_ip})"),
            entry.size,
            &format!("PC Direct (FTP) • /{}", entry.rel_path),
        );
    }
    completed
}

fn strip_list_flags(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.starts_with('-') && !trimmed.contains('/') {
        match trimmed.split_once(' ') {
            Some((_, rest)) => rest.trim(),
            None => "",
        }
    } else {
        trimmed
    }
}

/// Strictly normalizes an FTP path against `cwd`, clamping traversal safely and rejecting null/control chars.
fn normalize_ftp_path(cwd: &str, raw_arg: &str) -> Option<String> {
    if raw_arg.chars().any(|c| c == '\0' || c.is_control()) {
        return None;
    }
    let replaced = raw_arg.replace('\\', "/");
    let trimmed = replaced.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Some(cwd.to_string());
    }
    let mut parts: Vec<String> = if trimmed.starts_with('/') {
        Vec::new()
    } else if cwd.is_empty() {
        Vec::new()
    } else {
        cwd.split('/').filter(|s| !s.is_empty()).map(str::to_string).collect()
    };
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            // Explicitly refuse escaping above root rather than silently allowing strange probes.
            if parts.is_empty() {
                return None;
            }
            parts.pop();
        } else {
            parts.push(seg.to_string());
        }
    }
    Some(parts.join("/"))
}

fn format_unix_list_entry(e: &DavEntry, now_secs: u64) -> String {
    let kind = if e.is_dir { "drwxr-xr-x" } else { "-rw-r--r--" };
    let (year, month, day, hour, min, _) = unix_to_utc(e.modified_unix);
    let (now_year, _, _, _, _, _) = unix_to_utc(now_secs);
    let mname = MONTHS.get((month as usize).saturating_sub(1)).copied().unwrap_or("Jan");
    let ts = if e.modified_unix > 0 && now_year.saturating_sub(year) == 0 && e.modified_unix <= now_secs + 86400 {
        format!("{mname} {day:>2} {hour:02}:{min:02}")
    } else {
        format!("{mname} {day:>2}  {year:04}")
    };
    let size = if e.is_dir { 0 } else { e.size };
    format!("{kind} 1 xshare xshare {size:>12} {ts} {}\r\n", e.name)
}

fn format_mlst_entry(e: &DavEntry, is_root_self: bool) -> String {
    let typ = if is_root_self && e.rel_path.is_empty() {
        "cdir"
    } else if e.is_dir {
        "dir"
    } else {
        "file"
    };
    let modify = format_mdtm(e.modified_unix);
    if e.is_dir {
        let name = if is_root_self && e.rel_path.is_empty() { "/" } else { &e.name };
        format!("type={typ};modify={modify}; {name}\r\n")
    } else {
        format!("type={typ};size={};modify={modify}; {}\r\n", e.size, e.name)
    }
}

fn format_mdtm(ts_secs: u64) -> String {
    let (y, m, d, h, min, s) = unix_to_utc(ts_secs);
    format!("{y:04}{m:02}{d:02}{h:02}{min:02}{s:02}")
}

/// Howard Hinnant's civil-from-days UTC conversion (zero extra crate dependencies).
fn unix_to_utc(ts_secs: u64) -> (i32, u32, u32, u32, u32, u32) {
    let days = (ts_secs / 86_400) as i64;
    let rem = ts_secs % 86_400;
    let hour = (rem / 3600) as u32;
    let min = ((rem % 3600) / 60) as u32;
    let sec = (rem % 60) as u32;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m as u32, d as u32, hour, min, sec)
}
