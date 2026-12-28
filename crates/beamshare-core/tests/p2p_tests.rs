use std::time::Duration;

use beamshare_core::file_verification::sha256_hex_file;
use beamshare_core::settings::AppSettings;
use beamshare_core::{BeamshareEngine, BeamshareError, BeamshareEvent, TransferState};
use tempfile::TempDir;
use uuid::Uuid;

fn test_settings(dir: &TempDir, name: &str, visible: bool) -> AppSettings {
    AppSettings {
        device_name: name.to_string(),
        download_dir: dir.path().join(name),
        visibility_enabled: visible,
        transfer_port: 0,
        discovery_port: 0,
        chunk_size: 64 * 1024,
        request_timeout_secs: 20,
        enable_mdns: false,
        enable_udp_fallback: false,
        ..Default::default()
    }
}

#[tokio::test]
async fn tls_p2p_accept_transfers_multiple_files_and_verifies_sha256() {
    let tmp = TempDir::new().unwrap();
    let src_dir = tmp.path().join("Photos");
    tokio::fs::create_dir_all(src_dir.join("2026")).await.unwrap();
    let big: Vec<u8> = (0..220_000u32).map(|i| (i * 17 % 256) as u8).collect();
    tokio::fs::write(src_dir.join("clip.bin"), &big).await.unwrap();
    tokio::fs::write(src_dir.join("2026/empty.txt"), b"").await.unwrap();

    let receiver = BeamshareEngine::start_in_memory(test_settings(&tmp, "Receiver", true))
        .await
        .unwrap();
    let sender = BeamshareEngine::start_in_memory(test_settings(&tmp, "Sender", false))
        .await
        .unwrap();

    let mut rx_events = receiver.subscribe();
    let rx_handle = receiver.clone();
    let approver = tokio::spawn(async move {
        loop {
            if let Ok(BeamshareEvent::IncomingRequest { request }) = rx_events.recv().await {
                assert_eq!(request.sender_name, "Sender");
                assert_eq!(request.files.len(), 2);
                rx_handle.respond_to_request(&request.request_id, true).await.unwrap();
                break;
            }
        }
    });

    let files = sender.inspect_files(&[src_dir.clone()]).unwrap();
    let fp = receiver.identity.cert_fingerprint.clone();
    let snap = sender
        .connections
        .send_files(
            Uuid::new_v4().to_string(),
            "127.0.0.1".into(),
            receiver.transfer_port,
            "Receiver".into(),
            Some(fp),
            files,
        )
        .await
        .unwrap();

    approver.await.unwrap();
    assert_eq!(snap.state, TransferState::Completed);
    assert!(snap.files.iter().all(|f| f.sha256_verified));

    let recv_clip = tmp.path().join("Receiver/Photos/clip.bin");
    assert_eq!(
        sha256_hex_file(&recv_clip).await.unwrap(),
        sha256_hex_file(&src_dir.join("clip.bin")).await.unwrap()
    );
    assert_eq!(
        tokio::fs::read(tmp.path().join("Receiver/Photos/2026/empty.txt")).await.unwrap(),
        b""
    );

    sender.shutdown().await;
    receiver.shutdown().await;
}

#[tokio::test]
async fn receiver_reject_prevents_transfer_and_saves_zero_files() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("secret.txt");
    tokio::fs::write(&src, b"do not save me").await.unwrap();

    let receiver = BeamshareEngine::start_in_memory(test_settings(&tmp, "Receiver", true))
        .await
        .unwrap();
    let sender = BeamshareEngine::start_in_memory(test_settings(&tmp, "Sender", false))
        .await
        .unwrap();

    let mut rx_events = receiver.subscribe();
    let rx_handle = receiver.clone();
    let rejecter = tokio::spawn(async move {
        loop {
            if let Ok(BeamshareEvent::IncomingRequest { request }) = rx_events.recv().await {
                rx_handle.respond_to_request(&request.request_id, false).await.unwrap();
                break;
            }
        }
    });

    let files = sender.inspect_files(&[src]).unwrap();
    let err = sender
        .connections
        .send_files(
            Uuid::new_v4().to_string(),
            "127.0.0.1".into(),
            receiver.transfer_port,
            "Receiver".into(),
            Some(receiver.identity.cert_fingerprint.clone()),
            files,
        )
        .await;

    rejecter.await.unwrap();
    assert!(matches!(err, Err(BeamshareError::Rejected(_))));
    assert!(!tmp.path().join("Receiver/secret.txt").exists());

    sender.shutdown().await;
    receiver.shutdown().await;
}

#[tokio::test]
async fn hidden_receiver_and_wrong_tls_fingerprint_are_blocked() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("file.txt");
    tokio::fs::write(&src, b"hello").await.unwrap();

    let receiver = BeamshareEngine::start_in_memory(test_settings(&tmp, "HiddenRx", false))
        .await
        .unwrap();
    let sender = BeamshareEngine::start_in_memory(test_settings(&tmp, "Sender", false))
        .await
        .unwrap();

    let files = sender.inspect_files(&[src.clone()]).unwrap();
    let res_hidden = sender
        .connections
        .send_files(
            Uuid::new_v4().to_string(),
            "127.0.0.1".into(),
            receiver.transfer_port,
            "HiddenRx".into(),
            None,
            files.clone(),
        )
        .await;
    assert!(res_hidden.is_err());

    // Turn visibility ON, then verify mismatched TLS certificate fingerprint is rejected!
    receiver.set_visibility(true).await.unwrap();
    let res_mitm = sender
        .connections
        .send_files(
            Uuid::new_v4().to_string(),
            "127.0.0.1".into(),
            receiver.transfer_port,
            "HiddenRx".into(),
            Some("deadbeefdeadbeef".into()),
            files,
        )
        .await;
    assert!(matches!(res_mitm, Err(BeamshareError::Crypto(_))));

    sender.shutdown().await;
    receiver.shutdown().await;
}

#[tokio::test]
async fn sender_cancel_while_waiting_clears_receiver_request() {
    let tmp = TempDir::new().unwrap();
    let src = tmp.path().join("wait.txt");
    tokio::fs::write(&src, b"cancel me").await.unwrap();

    let receiver = BeamshareEngine::start_in_memory(test_settings(&tmp, "Receiver", true))
        .await
        .unwrap();
    let sender = BeamshareEngine::start_in_memory(test_settings(&tmp, "Sender", false))
        .await
        .unwrap();

    let mut rx_events = receiver.subscribe();
    let tid = Uuid::new_v4().to_string();
    let tid_cancel = tid.clone();
    let s_clone = sender.clone();
    let files = sender.inspect_files(&[src]).unwrap();

    let send_task = tokio::spawn(async move {
        s_clone
            .connections
            .send_files(
                tid,
                "127.0.0.1".into(),
                receiver.transfer_port,
                "Receiver".into(),
                Some(receiver.identity.cert_fingerprint.clone()),
                files,
            )
            .await
    });

    // Wait for receiver to see IncomingRequest, then cancel from sender!
    let mut saw_incoming = false;
    let mut saw_cleared = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !(saw_incoming && saw_cleared) {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(500), rx_events.recv()).await {
            match ev {
                BeamshareEvent::IncomingRequest { .. } => {
                    saw_incoming = true;
                    sender.cancel_transfer(&tid_cancel).await;
                }
                BeamshareEvent::IncomingRequestCleared { .. } => {
                    saw_cleared = true;
                }
                _ => {}
            }
        }
    }
    let res = send_task.await.unwrap();
    assert!(matches!(res, Err(BeamshareError::Cancelled(_))));
    assert!(saw_incoming && saw_cleared);
    sender.shutdown().await;
}

#[tokio::test]
async fn cancel_cleans_up_partial_files_while_interruption_preserves_resume() {
    let tmp = TempDir::new().unwrap();
    let dl = tmp.path().join("dl");
    let partial_dir = dl.join(".beamshare-partial");
    let notif = beamshare_core::NotificationManager::new();
    let tm = beamshare_core::TransferManager::new(notif);

    let data = vec![7u8; 140_000];
    let summary = vec![beamshare_core::transfer_protocol::TransferFileSummary {
        id: "f0".into(),
        name: "movie.bin".into(),
        rel_path: "movie.bin".into(),
        size: data.len() as u64,
        mime_type: "application/octet-stream".into(),
        file_type: "BIN".into(),
    }];

    // 1. Interruption keeps partial chunk for resume.
    tm.init_receive("t1", "senderA", "Laptop", "10.0.0.2", &dl, 64 * 1024, &summary)
        .await
        .unwrap();
    let c0_sha = beamshare_core::file_verification::sha256_hex_bytes(&data[..65536]);
    tm.write_receive_chunk("t1", "f0", 0, &data[..65536], &c0_sha).await.unwrap();
    tm.detach_interrupted_receive("t1").await;

    let (resume, resumed_bytes) = tm
        .init_receive("t2", "senderA", "Laptop", "10.0.0.2", &dl, 64 * 1024, &summary)
        .await
        .unwrap();
    assert_eq!(resume[0].received_chunks, vec![0]);
    assert_eq!(resumed_bytes, 65536);

    // 2. Explicit cancel deletes incomplete `.part` and `.json` files cleanly!
    tm.cleanup_cancelled_receive("t2").await;
    let remaining: Vec<_> = std::fs::read_dir(&partial_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(remaining.is_empty(), "partial files must be deleted on cancel");
}
