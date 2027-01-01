use std::io::Write;
use std::time::Duration;

use android_server::security::{
    build_pinned_tls_client_config, generate_session_id, open_credentials, sha256_hex,
    EphemeralKeyExchange,
};
use android_server::{current_tls_fingerprint, start_server, stop_server};
use reqwest::multipart::{Form, Part};
use reqwest::StatusCode;
use shared::{
    FileHashResponse, HandshakeAck, HandshakeInit, FILE_SHA256_HEADER, PROTOCOL_VERSION,
    SESSION_ID_HEADER, SESSION_TOKEN_HEADER,
};

fn pick_free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_to_end_handshake_pinned_tls_integrity_and_revocation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sample_path = dir.path().join("movie.bin");
    let sample_bytes = b"X-Share v2 TLS 1.3 zero-copy Range streaming integrity test!".repeat(256);
    {
        let mut f = std::fs::File::create(&sample_path).expect("create sample");
        f.write_all(&sample_bytes).expect("write sample");
    }
    let expected_hash = sha256_hex(&sample_bytes);

    let port = pick_free_port();
    start_server(
        dir.path().to_string_lossy().into_owned(),
        "123456".to_string(),
        port,
    )
    .expect("start_server");
    let tls_fp = current_tls_fingerprint();
    assert_eq!(tls_fp.len(), 64, "server should expose 64-hex SHA-256 cert fingerprint");

    let base_http = format!("http://127.0.0.1:{port}");
    let base_https = format!("https://127.0.0.1:{port}");

    // 1. Check /health advertises v2 + TLS + capabilities (no secrets).
    let plain_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let health: serde_json::Value = plain_client
        .get(format!("{base_http}/health"))
        .send()
        .await
        .expect("GET /health")
        .json()
        .await
        .unwrap();
    assert_eq!(health["protocol"].as_u64(), Some(PROTOCOL_VERSION as u64));
    assert_eq!(health["tls"].as_bool(), Some(true));
    assert_eq!(health["tls_fp"].as_str(), Some(tls_fp.as_str()));

    // 2. Unauthenticated access to /api/files must be rejected when PIN is set.
    let unauth = plain_client
        .get(format!("{base_http}/api/files"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 3. Perform ephemeral X25519 handshake -> decrypt ChaCha20-Poly1305 session bundle.
    let session_id = generate_session_id();
    let kx = EphemeralKeyExchange::generate().unwrap();
    let init = HandshakeInit {
        session_id: session_id.clone(),
        client_name: "Test-PC".into(),
        platform: "windows".into(),
        client_pub_x25519_hex: kx.public_hex.clone(),
        protocol: PROTOCOL_VERSION,
    };
    let ack: HandshakeAck = plain_client
        .post(format!("{base_http}/api/handshake"))
        .json(&init)
        .send()
        .await
        .expect("POST /api/handshake")
        .json()
        .await
        .unwrap();
    assert_eq!(ack.tls_fp, tls_fp);

    let (aead_key, derived_token) = kx
        .derive_keys(&ack.server_pub_x25519_hex, &session_id)
        .unwrap();
    let creds = open_credentials(&aead_key, &session_id, &ack.encrypted_session).unwrap();
    assert_eq!(creds.pairing_token, derived_token.as_str());
    assert!(!creds.stream_token.is_empty());

    // 4. Reject a mismatched TLS fingerprint.
    let bad_tls = build_pinned_tls_client_config(&"0".repeat(64)).unwrap();
    let bad_client = reqwest::Client::builder()
        .use_preconfigured_tls((*bad_tls).clone())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    assert!(
        bad_client
            .get(format!("{base_https}/api/ping"))
            .header(SESSION_TOKEN_HEADER, &creds.pairing_token)
            .header(SESSION_ID_HEADER, &session_id)
            .send()
            .await
            .is_err(),
        "mismatched cert fingerprint must be rejected"
    );

    // 5. Connect over pinned TLS 1.3 and verify download + Range + /api/file-hash.
    let good_tls = build_pinned_tls_client_config(&ack.tls_fp).unwrap();
    let tls_client = reqwest::Client::builder()
        .use_preconfigured_tls((*good_tls).clone())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    let downloaded = tls_client
        .get(format!("{base_https}/api/download"))
        .query(&[("path", "movie.bin")])
        .header(SESSION_TOKEN_HEADER, &creds.pairing_token)
        .header(SESSION_ID_HEADER, &session_id)
        .send()
        .await
        .expect("HTTPS download");
    assert_eq!(downloaded.status(), StatusCode::OK);
    let body = downloaded.bytes().await.unwrap();
    assert_eq!(sha256_hex(&body), expected_hash);

    let hash_resp: FileHashResponse = tls_client
        .get(format!("{base_https}/api/file-hash"))
        .query(&[("path", "movie.bin")])
        .header(SESSION_TOKEN_HEADER, &creds.pairing_token)
        .header(SESSION_ID_HEADER, &session_id)
        .send()
        .await
        .expect("GET /api/file-hash")
        .json()
        .await
        .unwrap();
    assert_eq!(hash_resp.sha256, expected_hash);
    assert_eq!(hash_resp.size, sample_bytes.len() as u64);

    // Zero-copy HTTP Range request with ?token= works on the same port for media players.
    let range_resp = plain_client
        .get(format!("{base_http}/api/download"))
        .query(&[("path", "movie.bin"), ("token", creds.stream_token.as_str())])
        .header("Range", "bytes=0-15")
        .send()
        .await
        .expect("Range stream request");
    assert_eq!(range_resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(&range_resp.bytes().await.unwrap()[..], &sample_bytes[..16]);

    // 6. Upload over TLS returns matching X-File-Sha256 header.
    let upload_data = b"Uploaded over pinned TLS 1.3!".to_vec();
    let upload_expected = sha256_hex(&upload_data);
    let part = Part::bytes(upload_data).file_name("up.txt");
    let up_resp = tls_client
        .post(format!("{base_https}/api/upload"))
        .header(SESSION_TOKEN_HEADER, &creds.pairing_token)
        .header(SESSION_ID_HEADER, &session_id)
        .multipart(Form::new().part("file", part))
        .send()
        .await
        .expect("HTTPS upload");
    assert_eq!(up_resp.status(), StatusCode::CREATED);
    assert_eq!(
        up_resp
            .headers()
            .get(FILE_SHA256_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some(upload_expected.as_str())
    );

    // 7. Disconnect immediately revokes the temporary session token.
    let disc = tls_client
        .post(format!("{base_https}/api/disconnect"))
        .header(SESSION_TOKEN_HEADER, &creds.pairing_token)
        .header(SESSION_ID_HEADER, &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(disc.status(), StatusCode::OK);

    let after_disc = tls_client
        .get(format!("{base_https}/api/ping"))
        .header(SESSION_TOKEN_HEADER, &creds.pairing_token)
        .header(SESSION_ID_HEADER, &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(after_disc.status(), StatusCode::UNAUTHORIZED);

    stop_server();
}
