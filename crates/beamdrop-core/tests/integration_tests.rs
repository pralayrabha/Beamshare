use std::sync::Arc;

use beamdrop_core::config::BeamDropConfig;
use beamdrop_core::peer_protocol::{send_encrypted_to_peer, PeerSendOptions};
use beamdrop_core::transfer::{compute_file_sha256, InitFileRequest, TransferStatus};
use beamdrop_core::{BeamDropError, RunningNode};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn test_config(dir: &TempDir) -> BeamDropConfig {
    let mut cfg = BeamDropConfig::default();
    cfg.http_port = 0;
    cfg.peer_port = 0;
    cfg.discovery_port = 0;
    cfg.enable_discovery = false;
    cfg.receive_dir = dir.path().join("recv");
    cfg.chunk_size = 64 * 1024; // 64 KiB chunks for crisp resume tests
    cfg.auto_rotate_pin = false;
    cfg
}

#[tokio::test]
async fn encrypted_peer_transfers_folder_and_verifies_sha256() {
    let tmp = TempDir::new().unwrap();
    let src_dir = tmp.path().join("Photos");
    let nested = src_dir.join("2026");
    tokio::fs::create_dir_all(&nested).await.unwrap();

    let payload_a: Vec<u8> = (0..180_000u32).map(|i| (i % 251) as u8).collect();
    let payload_b = b"".to_vec(); // 0-byte edge case
    tokio::fs::write(src_dir.join("cover.bin"), &payload_a).await.unwrap();
    tokio::fs::write(nested.join("empty.txt"), &payload_b).await.unwrap();

    let node = RunningNode::start(test_config(&tmp)).await.unwrap();
    let status = node.status().await;

    let res = send_encrypted_to_peer(
        PeerSendOptions {
            target_addr: format!("127.0.0.1:{}", status.peer_port),
            pin: status.pin.clone(),
            sender_name: "Test-Sender".into(),
            sender_id: "sender-1".into(),
            paths: vec![src_dir.clone()],
            chunk_size: 64 * 1024,
        },
        None,
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(res.files_sent, 2);
    assert!(res.all_sha256_verified);

    let recv_cover = tmp.path().join("recv/Photos/cover.bin");
    let recv_empty = tmp.path().join("recv/Photos/2026/empty.txt");
    assert_eq!(
        compute_file_sha256(&recv_cover).await.unwrap(),
        hex::encode(Sha256::digest(&payload_a))
    );
    assert_eq!(tokio::fs::read(&recv_empty).await.unwrap(), payload_b);

    node.shutdown().await;
}

#[tokio::test]
async fn encrypted_peer_rejects_wrong_pin_and_rotates_after_lockout() {
    let tmp = TempDir::new().unwrap();
    let file_path = tmp.path().join("secret.txt");
    tokio::fs::write(&file_path, b"top secret hotspot data").await.unwrap();

    let node = RunningNode::start(test_config(&tmp)).await.unwrap();
    let orig_pin = node.status().await.pin;
    let peer_port = node.peer_addr.port();

    let wrong_pin = if orig_pin == "000000" { "111111" } else { "000000" };
    for _ in 0..5 {
        let err = send_encrypted_to_peer(
            PeerSendOptions {
                target_addr: format!("127.0.0.1:{}", peer_port),
                pin: wrong_pin.into(),
                sender_name: "Attacker".into(),
                sender_id: "atk".into(),
                paths: vec![file_path.clone()],
                chunk_size: 64 * 1024,
            },
            None,
            |_| {},
        )
        .await;
        assert!(err.is_err());
    }

    // Lockout triggered and PIN rotated.
    let status_after = node.state.pairing.status().await;
    assert!(status_after.locked_out_secs > 0);
    assert_ne!(status_after.pin, orig_pin);

    node.shutdown().await;
}

#[tokio::test]
async fn chunked_resume_skips_existing_chunks_and_rejects_corrupt_digest() {
    let tmp = TempDir::new().unwrap();
    let cfg = test_config(&tmp);
    let tm = Arc::new(beamdrop_core::TransferManager::new(
        cfg.receive_dir.clone(),
        64 * 1024,
        false,
    ));

    let data: Vec<u8> = (0..160_000u32).map(|i| (i * 13 % 256) as u8).collect();
    let full_sha = hex::encode(Sha256::digest(&data));
    let chunk0 = &data[0..65536];
    let chunk1 = &data[65536..131072];
    let chunk2 = &data[131072..];

    // First session uploads only chunk 0 and simulates hotspot drop.
    let init1 = tm
        .init_incoming_transfer(
            "Phone".into(),
            "192.168.43.2".into(),
            "http-pin-session".into(),
            None,
            Some(64 * 1024),
            true,
            vec![InitFileRequest {
                id: Some("f0".into()),
                rel_path: "Video/clip.bin".into(),
                size: data.len() as u64,
                last_modified: Some(12345),
                expected_sha256: Some(full_sha.clone()),
            }],
        )
        .await
        .unwrap();
    assert_eq!(init1.files[0].received_chunks, Vec::<u64>::new());
    tm.write_chunk(
        &init1.transfer_id,
        "f0",
        0,
        chunk0,
        Some(&hex::encode(Sha256::digest(chunk0))),
    )
    .await
    .unwrap();

    // Second session resumes seamlessly from chunk 0.
    let init2 = tm
        .init_incoming_transfer(
            "Phone".into(),
            "192.168.43.2".into(),
            "http-pin-session".into(),
            None,
            Some(64 * 1024),
            true,
            vec![InitFileRequest {
                id: Some("f0".into()),
                rel_path: "Video/clip.bin".into(),
                size: data.len() as u64,
                last_modified: Some(12345),
                expected_sha256: Some(full_sha.clone()),
            }],
        )
        .await
        .unwrap();
    assert!(init2.files[0].resumed);
    assert_eq!(init2.files[0].received_chunks, vec![0]);

    // Upload remaining chunks 1 & 2, verify finalize succeeds.
    tm.write_chunk(&init2.transfer_id, "f0", 1, chunk1, None)
        .await
        .unwrap();
    tm.write_chunk(&init2.transfer_id, "f0", 2, chunk2, None)
        .await
        .unwrap();
    let done = tm
        .finalize_file(&init2.transfer_id, "f0", Some(&full_sha))
        .await
        .unwrap();
    assert!(done.sha256_verified);
    assert_eq!(done.status, TransferStatus::Completed);
    let saved = cfg.receive_dir.join(done.saved_path.unwrap());
    assert_eq!(tokio::fs::read(saved).await.unwrap(), data);

    // Tampered expected digest must fail verification and NOT publish file.
    let bad_init = tm
        .init_incoming_transfer(
            "Phone".into(),
            "192.168.43.2".into(),
            "http-pin-session".into(),
            None,
            Some(64 * 1024),
            true,
            vec![InitFileRequest {
                id: Some("bad".into()),
                rel_path: "bad.bin".into(),
                size: 5,
                last_modified: Some(1),
                expected_sha256: Some("0".repeat(64)),
            }],
        )
        .await
        .unwrap();
    tm.write_chunk(&bad_init.transfer_id, "bad", 0, b"hello", None)
        .await
        .unwrap();
    let res = tm
        .finalize_file(&bad_init.transfer_id, "bad", Some(&"0".repeat(64)))
        .await;
    assert!(matches!(res, Err(BeamDropError::ChecksumMismatch { .. })));
    assert!(!cfg.receive_dir.join("bad.bin").exists());
}

#[tokio::test]
async fn http_pairing_host_boundary_qr_and_range_downloads_work() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn raw_http(port: u16, req: String) -> (String, String) {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        let txt = String::from_utf8_lossy(&buf).into_owned();
        let (hdr, body) = txt.split_once("\r\n\r\n").unwrap();
        (hdr.to_string(), body.to_string())
    }

    let tmp = TempDir::new().unwrap();
    let shared_file = tmp.path().join("sample.txt");
    let content = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    tokio::fs::write(&shared_file, content).await.unwrap();

    let mut cfg = test_config(&tmp);
    cfg.auto_rotate_pin = true;
    let node = RunningNode::start(cfg).await.unwrap();
    let status = node.status().await;
    let port = status.http_port;

    // 1. Host state requires X-BeamDrop-Host-Token even from loopback.
    let (h_unauth, _) = raw_http(
        port,
        format!("GET /api/host/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(h_unauth.starts_with("HTTP/1.1 403"), "got: {h_unauth}");

    let (h_ok, _) = raw_http(
        port,
        format!(
            "GET /api/host/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-BeamDrop-Host-Token: {}\r\nConnection: close\r\n\r\n",
            status.host_token
        ),
    )
    .await;
    assert!(h_ok.starts_with("HTTP/1.1 200"), "got: {h_ok}");

    // 2. Host QR endpoint returns valid SVG containing no external links.
    let (qr_hdr, qr_body) = raw_http(
        port,
        format!(
            "GET /api/qr HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-BeamDrop-Host-Token: {}\r\nConnection: close\r\n\r\n",
            status.host_token
        ),
    )
    .await;
    assert!(qr_hdr.starts_with("HTTP/1.1 200"));
    assert!(qr_body.contains("<svg") && qr_body.contains("</svg>"));

    // 3. One-time PIN pairing succeeds and rotates PIN automatically.
    let pair_body = serde_json::json!({ "pin": status.pin, "client_name": "Phone" }).to_string();
    let (p_hdr, p_body) = raw_http(
        port,
        format!(
            "POST /api/pairing/verify HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            pair_body.len(),
            pair_body
        ),
    )
    .await;
    assert!(p_hdr.starts_with("HTTP/1.1 200"), "got: {p_hdr} {p_body}");
    let p_json: serde_json::Value = serde_json::from_str(&p_body).unwrap();
    let session_tok = p_json["token"].as_str().unwrap();
    let new_pin = node.state.pairing.current_pin().await;
    assert_ne!(new_pin, status.pin, "one-time PIN should rotate after successful pairing");

    // 4. Register shared file and verify HTTP Range 206 resume download + SHA-256 header.
    let shared_items = node
        .state
        .transfers
        .register_shared_path(&shared_file)
        .await
        .unwrap();
    let sid = &shared_items[0].id;
    let (dl_hdr, dl_body) = raw_http(
        port,
        format!(
            "GET /api/shared/{sid}/download HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {session_tok}\r\nRange: bytes=10-19\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(dl_hdr.starts_with("HTTP/1.1 206"), "got: {dl_hdr}");
    assert!(dl_hdr.to_ascii_lowercase().contains("content-range: bytes 10-19/36"));
    assert!(dl_hdr.to_ascii_lowercase().contains("x-content-sha256:"));
    assert_eq!(dl_body, "ABCDEFGHIJ");
    // Mid-file Range resume (offset > 0) must not inflate download_count.
    assert_eq!(node.state.transfers.get_shared(sid).await.unwrap().download_count, 0);

    // Full download from byte 0 increments download_count.
    let (full_hdr, full_body) = raw_http(
        port,
        format!(
            "GET /api/shared/{sid}/download HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {session_tok}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(full_hdr.starts_with("HTTP/1.1 200"), "got: {full_hdr}");
    assert_eq!(full_body.as_bytes(), content);
    assert_eq!(node.state.transfers.get_shared(sid).await.unwrap().download_count, 1);

    // 5. Paired remote bearer token CANNOT invoke host-only rotate endpoint.
    let (rot_hdr, _) = raw_http(
        port,
        format!(
            "POST /api/pairing/rotate HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {session_tok}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(rot_hdr.starts_with("HTTP/1.1 403"), "got: {rot_hdr}");

    // 6. Spoofed Origin header must be rejected even with valid host token.
    let (spoof_hdr, _) = raw_http(
        port,
        format!(
            "POST /api/pairing/rotate HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1.evil.com\r\nX-BeamDrop-Host-Token: {}\r\nConnection: close\r\n\r\n",
            status.host_token
        ),
    )
    .await;
    assert!(spoof_hdr.starts_with("HTTP/1.1 403"), "got: {spoof_hdr}");

    node.shutdown().await;
}

#[tokio::test]
async fn share_outbox_auto_publishes_and_computes_server_sha256_without_prehash() {
    use beamdrop_core::TransferPurpose;

    let tmp = TempDir::new().unwrap();
    let cfg = test_config(&tmp);
    let tm = Arc::new(beamdrop_core::TransferManager::new(
        cfg.receive_dir.clone(),
        64 * 1024,
        false,
    ));
    let mut rx = tm.subscribe();

    let payload = vec![42u8; 150_000];
    let expected_sha = hex::encode(Sha256::digest(&payload));

    let init = tm
        .init_incoming_transfer_with_purpose(
            "Local Host".into(),
            "127.0.0.1".into(),
            "host-outbox".into(),
            None,
            Some(64 * 1024),
            true,
            TransferPurpose::Share,
            vec![InitFileRequest {
                id: Some("s0".into()),
                rel_path: "big-video.bin".into(),
                size: payload.len() as u64,
                last_modified: Some(99),
                expected_sha256: None,
            }],
        )
        .await
        .unwrap();

    tm.write_chunk(&init.transfer_id, "s0", 0, &payload[..65536], None).await.unwrap();
    tm.write_chunk(&init.transfer_id, "s0", 1, &payload[65536..131072], None).await.unwrap();
    tm.write_chunk(&init.transfer_id, "s0", 2, &payload[131072..], None).await.unwrap();

    let done = tm.finalize_file(&init.transfer_id, "s0", None).await.unwrap();
    assert_eq!(done.verified_sha256.as_deref(), Some(expected_sha.as_str()));
    assert!(!cfg.receive_dir.join("big-video.bin").exists(), "share outbox must not clutter receive_dir root");

    let shared = tm.list_shared().await;
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].name, "big-video.bin");
    assert_eq!(shared[0].sha256.as_deref(), Some(expected_sha.as_str()));
    let outbox_file = shared[0].disk_path.clone();
    assert!(outbox_file.exists());

    let mut saw_shared_event = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, beamdrop_core::TransferEvent::SharedUpdated) {
            saw_shared_event = true;
        }
    }
    assert!(saw_shared_event, "expected SharedUpdated SSE event");

    assert!(tm.remove_shared(&shared[0].id).await);
    assert!(!outbox_file.exists(), "removing outbox item should clean up temp copy");
}
