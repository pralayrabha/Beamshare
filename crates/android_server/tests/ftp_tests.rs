use std::sync::Arc;

use android_server::webdav::{start_direct_server, DirectTransferConfig, FdOpener};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

fn make_local_opener() -> FdOpener {
    Arc::new(|path: &str| std::fs::File::open(path).map_err(|e| e.to_string()))
}

async fn read_reply(reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) -> (u16, String) {
    let mut lines = Vec::new();
    let mut first = String::new();
    reader.read_line(&mut first).await.unwrap();
    assert!(!first.is_empty(), "unexpected EOF waiting for FTP reply");
    let code: u16 = first[..3].parse().expect("3-digit FTP reply code");
    lines.push(first.clone());
    if first.as_bytes().get(3) == Some(&b'-') {
        let end_prefix = format!("{code} ");
        loop {
            let mut next = String::new();
            reader.read_line(&mut next).await.unwrap();
            lines.push(next.clone());
            if next.starts_with(&end_prefix) {
                break;
            }
        }
    }
    (code, lines.concat())
}

async fn send_cmd(writer: &mut tokio::net::tcp::OwnedWriteHalf, cmd: &str) {
    writer.write_all(format!("{cmd}\r\n").as_bytes()).await.unwrap();
    writer.flush().await.unwrap();
}

async fn open_pasv(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
) -> TcpStream {
    send_cmd(writer, "PASV").await;
    let (code, text) = read_reply(reader).await;
    assert_eq!(code, 227, "expected 227 PASV, got {text}");
    let start = text.find('(').unwrap() + 1;
    let end = text.find(')').unwrap();
    let nums: Vec<u16> = text[start..end].split(',').map(|s| s.parse().unwrap()).collect();
    assert_eq!(nums.len(), 6);
    let ip = format!("{}.{}.{}.{}", nums[0], nums[1], nums[2], nums[3]);
    let port = (nums[4] << 8) | nums[5];
    TcpStream::connect(format!("{ip}:{port}")).await.unwrap()
}

#[tokio::test]
async fn ftp_browse_download_resume_readonly_traversal_and_history_work() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, b"top-secret").unwrap();

    let sub = root.path().join("Videos");
    std::fs::create_dir_all(&sub).unwrap();
    let payload: Vec<u8> = (0..120_000).map(|i| (i % 251) as u8).collect();
    std::fs::write(sub.join("movie & clip.mp4"), &payload).unwrap();

    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(&secret, root.path().join("escape_link"));
    }

    let srv = start_direct_server(
        DirectTransferConfig {
            bind_ip: "127.0.0.1".into(),
            port: 0,
            ftp_port: Some(0),
            username: String::new(),
            password: String::new(),
            require_auth: Some(false),
            buffer_size_bytes: 1024 * 1024,
            session_ttl_secs: 600,
            share_kind: "storage".into(),
            root_path: Some(root.path().display().to_string()),
            tree_uri: None,
            root_label: "Internal Storage".into(),
            files: vec![],
        },
        make_local_opener(),
    )
    .expect("start direct server with FTP");

    let ftp_port = srv.state.ftp_port;
    assert!(ftp_port > 0, "FTP server must bind a valid port");

    let stream = TcpStream::connect(format!("127.0.0.1:{ftp_port}")).await.unwrap();
    let (rh, mut wh) = stream.into_split();
    let mut reader = BufReader::new(rh);

    // 1. Greeting & anonymous login (marks client connected immediately so UI hides address)
    let (code, _) = read_reply(&mut reader).await;
    assert_eq!(code, 220);

    send_cmd(&mut wh, "USER anonymous").await;
    assert_eq!(read_reply(&mut reader).await.0, 331);
    send_cmd(&mut wh, "PASS anonymous@").await;
    assert_eq!(read_reply(&mut reader).await.0, 230);
    assert_eq!(srv.state.snapshot(true).active_client_ip, "127.0.0.1");

    // 2. FEAT / SYST / OPTS UTF8 / PWD
    send_cmd(&mut wh, "SYST").await;
    assert_eq!(read_reply(&mut reader).await.0, 215);
    send_cmd(&mut wh, "FEAT").await;
    let (fcode, ftext) = read_reply(&mut reader).await;
    assert_eq!(fcode, 211);
    assert!(ftext.contains("UTF8") && ftext.contains("PASV") && ftext.contains("MLST"));
    send_cmd(&mut wh, "OPTS UTF8 ON").await;
    assert_eq!(read_reply(&mut reader).await.0, 200);
    send_cmd(&mut wh, "PWD").await;
    assert!(read_reply(&mut reader).await.1.contains("\"/\""));

    // 3. Root LIST includes Videos dir and excludes escaped symlink
    let mut data = open_pasv(&mut reader, &mut wh).await;
    send_cmd(&mut wh, "LIST").await;
    assert_eq!(read_reply(&mut reader).await.0, 150);
    let mut listing = String::new();
    data.read_to_string(&mut listing).await.unwrap();
    assert_eq!(read_reply(&mut reader).await.0, 226);
    assert!(listing.contains("Videos"), "listing was: {listing}");
    assert!(!listing.contains("escape_link"), "escaped symlink leaked: {listing}");

    // 4. Read-only enforcement & traversal refusal
    send_cmd(&mut wh, "DELE Videos/movie & clip.mp4").await;
    assert_eq!(read_reply(&mut reader).await.0, 550);
    send_cmd(&mut wh, "MKD hacker").await;
    assert_eq!(read_reply(&mut reader).await.0, 550);
    send_cmd(&mut wh, "STOR evil.exe").await;
    assert_eq!(read_reply(&mut reader).await.0, 550);
    send_cmd(&mut wh, "CWD ../../etc").await;
    assert_eq!(read_reply(&mut reader).await.0, 550);

    // 5. CWD into Videos, MLSD, SIZE, full RETR
    send_cmd(&mut wh, "CWD Videos").await;
    assert_eq!(read_reply(&mut reader).await.0, 250);
    let mut data = open_pasv(&mut reader, &mut wh).await;
    send_cmd(&mut wh, "MLSD").await;
    assert_eq!(read_reply(&mut reader).await.0, 150);
    let mut mlsd = String::new();
    data.read_to_string(&mut mlsd).await.unwrap();
    assert_eq!(read_reply(&mut reader).await.0, 226);
    assert!(mlsd.contains("type=file;size=120000;") && mlsd.contains("movie & clip.mp4"));

    send_cmd(&mut wh, "SIZE movie & clip.mp4").await;
    let (scode, stext) = read_reply(&mut reader).await;
    assert_eq!(scode, 213);
    assert!(stext.contains("120000"));

    send_cmd(&mut wh, "TYPE I").await;
    assert_eq!(read_reply(&mut reader).await.0, 200);
    let mut data = open_pasv(&mut reader, &mut wh).await;
    send_cmd(&mut wh, "RETR movie & clip.mp4").await;
    assert_eq!(read_reply(&mut reader).await.0, 150);
    let mut got = Vec::new();
    data.read_to_end(&mut got).await.unwrap();
    assert_eq!(read_reply(&mut reader).await.0, 226);
    assert_eq!(got, payload);

    // 6. Verify host history recorded the completed FTP download!
    let events = srv.state.drain_history();
    assert_eq!(events.len(), 1, "expected 1 download history event, got {events:?}");
    assert_eq!(events[0].action, "download");
    assert_eq!(events[0].file_name, "movie & clip.mp4");
    assert_eq!(events[0].size, payload.len() as u64);
    assert!(events[0].detail.contains("FTP"));

    // 7. REST resume download from offset 100_000 via EPSV
    send_cmd(&mut wh, "EPSV").await;
    let (ecode, etext) = read_reply(&mut reader).await;
    assert_eq!(ecode, 229, "expected 229 EPSV, got {etext}");
    let p_start = etext.find("|||").unwrap() + 3;
    let p_end = etext[p_start..].find('|').unwrap() + p_start;
    let eport: u16 = etext[p_start..p_end].parse().unwrap();
    let mut data = TcpStream::connect(format!("127.0.0.1:{eport}")).await.unwrap();
    send_cmd(&mut wh, "REST 100000").await;
    assert_eq!(read_reply(&mut reader).await.0, 350);
    send_cmd(&mut wh, "RETR movie & clip.mp4").await;
    assert_eq!(read_reply(&mut reader).await.0, 150);
    let mut tail = Vec::new();
    data.read_to_end(&mut tail).await.unwrap();
    assert_eq!(read_reply(&mut reader).await.0, 226);
    assert_eq!(tail, &payload[100_000..]);

    send_cmd(&mut wh, "QUIT").await;
    assert_eq!(read_reply(&mut reader).await.0, 221);

    srv.stop();
}
