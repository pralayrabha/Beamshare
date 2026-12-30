use std::fs::File;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use android_server::webdav::{
    is_allowed_local_ip, md5_hex, start_direct_server, DirectTransferConfig, FdOpener,
    SharedDirectFile,
};
use reqwest::Method;

fn make_local_opener() -> FdOpener {
    Arc::new(|path: &str| File::open(path).map_err(|e| format!("open {path}: {e}")))
}

fn parse_digest_challenge(hdr: &str) -> (String, String) {
    let mut realm = String::new();
    let mut nonce = String::new();
    for part in hdr.trim_start_matches("Digest ").split(',') {
        let p = part.trim();
        if let Some((k, v)) = p.split_once('=') {
            let val = v.trim_matches('"').to_string();
            match k.trim() {
                "realm" => realm = val,
                "nonce" => nonce = val,
                _ => {}
            }
        }
    }
    (realm, nonce)
}

fn build_digest_header(
    user: &str,
    pass: &str,
    realm: &str,
    nonce: &str,
    method: &str,
    uri: &str,
) -> String {
    let ha1 = md5_hex(format!("{user}:{realm}:{pass}").as_bytes());
    let ha2 = md5_hex(format!("{method}:{uri}").as_bytes());
    let nc = "00000001";
    let cnonce = "abcdef0123456789";
    let resp = md5_hex(format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}").as_bytes());
    format!(
        "Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", qop=auth, nc={nc}, cnonce=\"{cnonce}\", response=\"{resp}\", algorithm=MD5"
    )
}

#[test]
fn md5_matches_rfc1321_vectors() {
    assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(
        md5_hex(b"message digest"),
        "f96b697d7cb7938d525a2f31aaf161d0"
    );
}

#[test]
fn local_ip_guard_blocks_public_addresses() {
    assert!(is_allowed_local_ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
    assert!(is_allowed_local_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 43, 1))));
    assert!(is_allowed_local_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))));
    assert!(is_allowed_local_ip(IpAddr::V4(Ipv4Addr::new(172, 16, 4, 2))));
    assert!(is_allowed_local_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 10, 2))));
    assert!(!is_allowed_local_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
    assert!(!is_allowed_local_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
}

#[tokio::test]
async fn webdav_propfind_digest_basic_range_and_readonly_work() {
    let dir = tempfile::tempdir().unwrap();
    let p1 = dir.path().join("holiday video.mp4");
    let mut f1 = File::create(&p1).unwrap();
    let payload: Vec<u8> = (0..(3 * 1024 * 1024 + 137))
        .map(|i| (i % 251) as u8)
        .collect();
    f1.write_all(&payload).unwrap();

    let p2_bytes = b"hello xshare webdav";
    let p2 = dir.path().join("notes & info.txt");
    std::fs::write(&p2, p2_bytes).unwrap();

    let srv = start_direct_server(
        DirectTransferConfig {
            bind_ip: "127.0.0.1".into(),
            port: 0,
            username: "share-test".into(),
            password: "StrongPassword99".into(),
            buffer_size_bytes: 1024 * 1024, // 1 MiB reusable buffers
            session_ttl_secs: 600,
            files: vec![
                SharedDirectFile {
                    id: "f1".into(),
                    name: "holiday video.mp4".into(),
                    uri: p1.display().to_string(),
                    size: payload.len() as u64,
                    mime_type: "video/mp4".into(),
                    modified_unix: 1_700_000_000,
                },
                SharedDirectFile {
                    id: "f2".into(),
                    name: "notes & info.txt".into(),
                    uri: p2.display().to_string(),
                    size: p2_bytes.len() as u64,
                    mime_type: "text/plain".into(),
                    modified_unix: 1_700_000_010,
                },
            ],
        },
        make_local_opener(),
    )
    .expect("start direct server");

    let base = format!("http://127.0.0.1:{}", srv.state.port);
    let client = reqwest::Client::new();

    // 1. OPTIONS returns WebDAV capability headers
    let opt = client.request(Method::OPTIONS, format!("{base}/")).send().await.unwrap();
    assert_eq!(opt.status(), 200);
    assert_eq!(opt.headers().get("DAV").unwrap(), "1, 2");
    assert_eq!(opt.headers().get("MS-Author-Via").unwrap(), "DAV");

    // 2. Unauthenticated PROPFIND -> 401 with Digest challenge
    let propfind = Method::from_bytes(b"PROPFIND").unwrap();
    let unauth = client
        .request(propfind.clone(), format!("{base}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);
    let www = unauth
        .headers()
        .get("www-authenticate")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(www.starts_with("Digest "));
    let (realm, nonce) = parse_digest_challenge(&www);

    // 3. Invalid password rejected (401)
    let bad_hdr = build_digest_header("share-test", "wrongpass", &realm, &nonce, "PROPFIND", "/");
    let bad = client
        .request(propfind.clone(), format!("{base}/"))
        .header("Authorization", bad_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 401);

    // 4. Authenticated PROPFIND returns valid 207 Multi-Status XML with escaped names & encoded hrefs
    let ok_hdr = build_digest_header("share-test", "StrongPassword99", &realm, &nonce, "PROPFIND", "/");
    let pf = client
        .request(propfind, format!("{base}/"))
        .header("Authorization", ok_hdr)
        .header("Depth", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(pf.status().as_u16(), 207);
    let xml = pf.text().await.unwrap();
    assert!(xml.contains("<D:multistatus"));
    assert!(xml.contains("/holiday%20video.mp4"));
    assert!(xml.contains("notes &amp; info.txt"));

    // 5. Write operations rejected (read-only share!)
    let put_res = client
        .put(format!("{base}/evil.txt"))
        .body("nope")
        .send()
        .await
        .unwrap();
    assert_eq!(put_res.status(), 403);
    let del_res = client
        .delete(format!("{base}/holiday%20video.mp4"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_res.status(), 403);

    // 6. Browser fallback HTML page works with Basic Auth too
    let idx = client
        .get(format!("{base}/"))
        .basic_auth("share-test", Some("StrongPassword99"))
        .send()
        .await
        .unwrap();
    assert_eq!(idx.status(), 200);
    let html = idx.text().await.unwrap();
    assert!(html.contains("X-Share PC Direct Transfer"));
    assert!(html.contains("holiday%20video.mp4"));

    // 7. Traversal attempt rejected
    let trav = client
        .get(format!("{base}/..%2Fsecret.txt"))
        .basic_auth("share-test", Some("StrongPassword99"))
        .send()
        .await
        .unwrap();
    assert!(trav.status() == 403 || trav.status() == 404);

    // 8. Byte-range GET (206 Partial Content) & invalid range (416)
    let partial = client
        .get(format!("{base}/holiday%20video.mp4"))
        .basic_auth("share-test", Some("StrongPassword99"))
        .header("Range", "bytes=100-199")
        .send()
        .await
        .unwrap();
    assert_eq!(partial.status(), 206);
    assert_eq!(partial.bytes().await.unwrap().as_ref(), &payload[100..200]);

    let bad_range = client
        .get(format!("{base}/holiday%20video.mp4"))
        .basic_auth("share-test", Some("StrongPassword99"))
        .header("Range", "bytes=999999999-")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_range.status(), 416);

    // 9. HEAD returns metadata with zero body
    let head = client
        .head(format!("{base}/holiday%20video.mp4"))
        .basic_auth("share-test", Some("StrongPassword99"))
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(
        head.headers().get("content-length").unwrap().to_str().unwrap(),
        payload.len().to_string()
    );

    // 10. Full streaming download via Digest Auth matches exact bytes & updates metrics!
    let uri = "/holiday%20video.mp4";
    let dl_hdr = build_digest_header("share-test", "StrongPassword99", &realm, &nonce, "GET", uri);
    let full = client
        .get(format!("{base}{uri}"))
        .header("Authorization", dl_hdr)
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), 200);
    let got = full.bytes().await.unwrap();
    assert_eq!(got.len(), payload.len());
    assert_eq!(got.as_ref(), payload.as_slice());

    let uri2 = "/notes%20%26%20info.txt";
    let full2 = client
        .get(format!("{base}{uri2}"))
        .basic_auth("share-test", Some("StrongPassword99"))
        .send()
        .await
        .unwrap();
    assert_eq!(full2.status(), 200);
    assert_eq!(full2.text().await.unwrap(), "hello xshare webdav");

    // Allow Drop guard on StreamGuard to run
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    let st = srv.state.snapshot(true);
    assert!(st.completed);
    assert_eq!(st.completed_files, 2);
    assert!(st.bytes_transferred >= payload.len() as u64 + p2_bytes.len() as u64);
    assert_eq!(st.active_client_ip, "127.0.0.1");

    // 11. Public bind IP refused
    let refused = start_direct_server(
        DirectTransferConfig {
            bind_ip: "8.8.8.8".into(),
            port: 0,
            username: "u".into(),
            password: "strongpassword".into(),
            buffer_size_bytes: 1024 * 1024,
            session_ttl_secs: 60,
            files: vec![],
        },
        make_local_opener(),
    );
    assert!(refused.is_err());

    srv.stop();
}
