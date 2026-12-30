use android_server::server::{build_router, ServerState};
use reqwest::multipart::{Form, Part};
use reqwest::StatusCode;
use shared::{FileEntry, AUTH_PIN_HEADER};
use tempfile::TempDir;
use tokio::net::TcpListener;

async fn spawn_test_server(pin: &str) -> (String, TempDir) {
    let tmp = TempDir::new().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let state = ServerState::new(root, pin.to_string());
    let app = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), tmp)
}

#[tokio::test]
async fn pin_auth_and_path_traversal_are_enforced() {
    let (base, tmp) = spawn_test_server("482910").await;
    tokio::fs::write(tmp.path().join("ok.txt"), b"hello").await.unwrap();
    let client = reqwest::Client::new();

    // Missing PIN -> 401
    let r = client.get(format!("{base}/api/files?path=")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Wrong PIN -> 401
    let r = client
        .get(format!("{base}/api/files?path="))
        .header(AUTH_PIN_HEADER, "000000")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // Traversal `..` -> 400
    let r = client
        .get(format!("{base}/api/files?path=../../etc"))
        .header(AUTH_PIN_HEADER, "482910")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // Symlink escape outside root -> 400 (unix only)
    #[cfg(unix)]
    {
        let outside = TempDir::new().unwrap();
        let secret = outside.path().join("secret.txt");
        tokio::fs::write(&secret, b"top secret").await.unwrap();
        std::os::unix::fs::symlink(&secret, tmp.path().join("escape_link")).unwrap();
        let r = client
            .get(format!("{base}/api/download?path=escape_link"))
            .header(AUTH_PIN_HEADER, "482910")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }

    // Valid PIN -> 200
    let r = client
        .get(format!("{base}/api/files?path="))
        .header(AUTH_PIN_HEADER, "482910")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let entries: Vec<FileEntry> = r.json().await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "ok.txt");
}

#[tokio::test]
async fn range_download_streaming_upload_and_delete_work() {
    let (base, tmp) = spawn_test_server("913742").await;
    tokio::fs::create_dir(tmp.path().join("Videos")).await.unwrap();
    tokio::fs::create_dir(tmp.path().join("EmptyDir")).await.unwrap();
    tokio::fs::write(tmp.path().join("Videos/clip.bin"), b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ")
        .await
        .unwrap();

    let client = reqwest::Client::new();

    // 1. Range download (video scrubbing support via ServeFile)
    let r = client
        .get(format!("{base}/api/download?path=Videos/clip.bin"))
        .header(AUTH_PIN_HEADER, "913742")
        .header("Range", "bytes=10-15")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.bytes().await.unwrap().as_ref(), b"ABCDEF");

    // 1b. Stream token requires X-Auth-Pin; valid ?token= allows Range download without PIN header
    let no_auth = client.get(format!("{base}/api/stream-token")).send().await.unwrap();
    assert_eq!(no_auth.status(), StatusCode::UNAUTHORIZED);
    let tok_json: serde_json::Value = client
        .get(format!("{base}/api/stream-token"))
        .header(AUTH_PIN_HEADER, "913742")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tok = tok_json["token"].as_str().unwrap();
    let bad_tok = client
        .get(format!("{base}/api/download?path=Videos/clip.bin&token=wrong"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_tok.status(), StatusCode::UNAUTHORIZED);
    let good_tok = client
        .get(format!("{base}/api/download?path=Videos/clip.bin&token={tok}"))
        .header("Range", "bytes=0-3")
        .send()
        .await
        .unwrap();
    assert_eq!(good_tok.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(good_tok.bytes().await.unwrap().as_ref(), b"0123");
    // Stream token must NOT unlock /api/files
    let tok_on_files = client
        .get(format!("{base}/api/files?path=&token={tok}"))
        .send()
        .await
        .unwrap();
    assert_eq!(tok_on_files.status(), StatusCode::UNAUTHORIZED);

    // 2. Streaming multipart upload (>3 MiB — exceeds Axum's default 2 MiB body limit!)
    let payload: Vec<u8> = (0..(3 * 1024 * 1024 + 54321))
        .map(|i| ((i * 31) % 256) as u8)
        .collect();
    let part = Part::bytes(payload.clone()).file_name("large_upload.bin");
    let form = Form::new().part("file", part);
    let r = client
        .post(format!("{base}/api/upload?path=Videos"))
        .header(AUTH_PIN_HEADER, "913742")
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let uploaded: Vec<FileEntry> = r.json().await.unwrap();
    assert_eq!(uploaded.len(), 1);
    assert_eq!(uploaded[0].path, "Videos/large_upload.bin");
    assert_eq!(tokio::fs::read(tmp.path().join("Videos/large_upload.bin")).await.unwrap(), payload);

    // 3. Delete non-empty dir -> 409 Conflict
    let r = client
        .delete(format!("{base}/api/delete?path=Videos"))
        .header(AUTH_PIN_HEADER, "913742")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);

    // 4. Delete root -> 400 Bad Request
    let r = client
        .delete(format!("{base}/api/delete?path="))
        .header(AUTH_PIN_HEADER, "913742")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // 5. Delete file & empty directory -> 200 OK
    let r = client
        .delete(format!("{base}/api/delete?path=Videos/clip.bin"))
        .header(AUTH_PIN_HEADER, "913742")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let r = client
        .delete(format!("{base}/api/delete?path=EmptyDir"))
        .header(AUTH_PIN_HEADER, "913742")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(!tmp.path().join("EmptyDir").exists());
}

#[tokio::test]
async fn move_copy_and_connection_tracking_work() {
    let tmp = TempDir::new().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let state = ServerState::new(root, "556677".to_string());
    let state_chk = state.clone();
    let app = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    assert!(!state_chk.is_client_connected());

    tokio::fs::create_dir(tmp.path().join("SrcDir")).await.unwrap();
    tokio::fs::create_dir(tmp.path().join("DestDir")).await.unwrap();
    tokio::fs::write(tmp.path().join("SrcDir/photo.jpg"), b"JPEGDATA").await.unwrap();

    let client = reqwest::Client::new();

    // Auth'd call marks client connected
    let r = client
        .get(format!("{base}/api/files?path="))
        .header(AUTH_PIN_HEADER, "556677")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(state_chk.is_client_connected());

    // Copy file -> preserves source
    let r = client
        .post(format!("{base}/api/copy"))
        .header(AUTH_PIN_HEADER, "556677")
        .json(&serde_json::json!({ "src": "SrcDir/photo.jpg", "dest_dir": "DestDir" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let copied: FileEntry = r.json().await.unwrap();
    assert_eq!(copied.path, "DestDir/photo.jpg");
    assert!(tmp.path().join("SrcDir/photo.jpg").exists());

    // Second copy auto-renames on collision
    let r = client
        .post(format!("{base}/api/copy"))
        .header(AUTH_PIN_HEADER, "556677")
        .json(&serde_json::json!({ "src": "SrcDir/photo.jpg", "dest_dir": "DestDir" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let copied2: FileEntry = r.json().await.unwrap();
    assert_eq!(copied2.path, "DestDir/photo (1).jpg");

    // Move file -> removes source, auto-renames since DestDir/photo.jpg exists
    let r = client
        .post(format!("{base}/api/move"))
        .header(AUTH_PIN_HEADER, "556677")
        .json(&serde_json::json!({ "src": "SrcDir/photo.jpg", "dest_dir": "DestDir" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let moved: FileEntry = r.json().await.unwrap();
    assert_eq!(moved.path, "DestDir/photo (2).jpg");
    assert!(!tmp.path().join("SrcDir/photo.jpg").exists());

    // Moving a folder into itself -> 400
    let r = client
        .post(format!("{base}/api/move"))
        .header(AUTH_PIN_HEADER, "556677")
        .json(&serde_json::json!({ "src": "DestDir", "dest_dir": "DestDir" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // Ping returns ok + session_id while connected
    let ping_r = client
        .get(format!("{base}/api/ping"))
        .header(AUTH_PIN_HEADER, "556677")
        .send()
        .await
        .unwrap();
    assert_eq!(ping_r.status(), StatusCode::OK);
    let ping_json: serde_json::Value = ping_r.json().await.unwrap();
    assert_eq!(ping_json["ok"], true);
    assert!(!ping_json["session_id"].as_str().unwrap_or("").is_empty());

    // Activity endpoint records event for host history
    let act_r = client
        .post(format!("{base}/api/activity"))
        .header(AUTH_PIN_HEADER, "556677")
        .json(&serde_json::json!({
            "action": "download",
            "file_name": "photo.jpg",
            "size": 8,
            "client_name": "Test-PC",
            "detail": "Saved to Downloads/X-Share"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(act_r.status(), StatusCode::OK);
    let drained = state_chk.drain_history();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].action, "download");
    assert_eq!(drained[0].peer_name, "Test-PC");
    assert_eq!(drained[0].detail, "Saved to Downloads/X-Share");

    // Explicit disconnect clears connected flag AND auto-rotates 6-digit PIN
    let r = client
        .post(format!("{base}/api/disconnect"))
        .header(AUTH_PIN_HEADER, "556677")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(!state_chk.is_client_connected());
    let rotated = state_chk.current_pin();
    assert_eq!(rotated.len(), 6);
    assert_ne!(rotated, "556677");

    // Old PIN must be rejected after disconnect; rotated PIN must succeed
    let old_r = client
        .get(format!("{base}/api/ping"))
        .header(AUTH_PIN_HEADER, "556677")
        .send()
        .await
        .unwrap();
    assert_eq!(old_r.status(), StatusCode::UNAUTHORIZED);
    let new_r = client
        .get(format!("{base}/api/ping"))
        .header(AUTH_PIN_HEADER, &rotated)
        .send()
        .await
        .unwrap();
    assert_eq!(new_r.status(), StatusCode::OK);
}

#[tokio::test]
async fn pin_free_mode_allows_requests_and_keeps_pin_empty_on_disconnect() {
    let tmp = TempDir::new().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    tokio::fs::write(tmp.path().join("sample.txt"), b"pinless").await.unwrap();
    let state = ServerState::new(root, String::new());
    let state_chk = state.clone();
    let app = build_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // No X-Auth-Pin header -> 200 OK
    let r = client.get(format!("{base}/api/files?path=")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let entries: Vec<FileEntry> = r.json().await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "sample.txt");

    // Path traversal is still blocked even without PIN
    let trav = client
        .get(format!("{base}/api/files?path=../../etc"))
        .send()
        .await
        .unwrap();
    assert_eq!(trav.status(), StatusCode::BAD_REQUEST);

    // Disconnect keeps PIN empty instead of generating a 6-digit PIN
    let disc = client.post(format!("{base}/api/disconnect")).send().await.unwrap();
    assert_eq!(disc.status(), StatusCode::OK);
    assert!(state_chk.current_pin().is_empty());

    let ping = client.get(format!("{base}/api/ping")).send().await.unwrap();
    assert_eq!(ping.status(), StatusCode::OK);
}
