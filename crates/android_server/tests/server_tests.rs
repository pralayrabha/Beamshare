use std::sync::Arc;

use android_server::server::{build_router, ServerState};
use reqwest::multipart::{Form, Part};
use reqwest::StatusCode;
use shared::{FileEntry, AUTH_PIN_HEADER};
use tempfile::TempDir;
use tokio::net::TcpListener;

async fn spawn_test_server(pin: &str) -> (String, TempDir) {
    let tmp = TempDir::new().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let state = ServerState {
        canonical_root: Arc::new(root),
        pin: Arc::new(pin.to_string()),
    };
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
