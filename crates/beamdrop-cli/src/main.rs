#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use beamdrop_core::config::{
    default_device_name, default_receive_dir, detect_network_interfaces, BeamDropConfig,
    DEFAULT_CHUNK_SIZE, DEFAULT_DISCOVERY_PORT, DEFAULT_HTTP_PORT, DEFAULT_PEER_PORT,
};
use beamdrop_core::discovery::discover_once;
use beamdrop_core::peer_protocol::{send_encrypted_to_peer, PeerSendOptions};
use beamdrop_core::qr::render_terminal_qr;
use beamdrop_core::RunningNode;
use clap::{Parser, Subcommand};

#[cfg(all(windows, not(debug_assertions)))]
fn attach_parent_console_if_cli() {
    // Only attach back to a console when explicit CLI arguments were passed.
    // Double-clicking beamdrop.exe (0 args) keeps zero terminal window!
    if std::env::args_os().len() > 1 {
        extern "system" {
            fn AttachConsole(dw_process_id: u32) -> i32;
        }
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(all(windows, not(debug_assertions))))]
fn attach_parent_console_if_cli() {}

#[cfg(windows)]
fn launch_app_window(url: &str) -> Option<std::process::Child> {
    use std::process::Command;

    let profile_dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("BeamDrop")
        .join("window-profile");
    let _ = std::fs::create_dir_all(&profile_dir);

    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        "msedge.exe",
        "chrome.exe",
    ];

    let app_arg = format!("--app={}", url);
    let data_arg = format!("--user-data-dir={}", profile_dir.display());
    for exe in candidates {
        let try_path = std::path::Path::new(exe);
        if exe.contains('\\') && !try_path.exists() {
            continue;
        }
        if let Ok(child) = Command::new(exe)
            .args([
                app_arg.as_str(),
                "--window-size=1080,760",
                data_arg.as_str(),
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-features=msEdgeWelcomePage",
            ])
            .spawn()
        {
            return Some(child);
        }
    }
    None
}

#[cfg(not(windows))]
fn launch_app_window(_url: &str) -> Option<std::process::Child> {
    None
}

#[derive(Parser)]
#[command(
    name = "beamdrop",
    version,
    about = "Offline mobile hotspot & Wi-Fi file transfer (QR/PIN pairing, resume, SHA-256, X25519+ChaCha20-Poly1305)"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the BeamDrop web UI server, hotspot discovery, and encrypted peer listener (default)
    Serve {
        /// HTTP web UI port
        #[arg(long, default_value_t = DEFAULT_HTTP_PORT)]
        port: u16,

        /// Encrypted native peer TCP port (X25519 + ChaCha20-Poly1305)
        #[arg(long, default_value_t = DEFAULT_PEER_PORT)]
        peer_port: u16,

        /// UDP discovery port
        #[arg(long, default_value_t = DEFAULT_DISCOVERY_PORT)]
        discovery_port: u16,

        /// Folder where received files are saved
        #[arg(short, long)]
        dir: Option<PathBuf>,

        /// Friendly device name displayed to nearby peers
        #[arg(short, long)]
        name: Option<String>,

        /// Files or folders to immediately share for zero-install browser download
        #[arg(long)]
        share: Vec<PathBuf>,

        /// Require clicking Approve on the host even after a valid PIN is entered
        #[arg(long, default_value_t = false)]
        require_approval: bool,

        /// Keep the same 6-digit PIN until manually rotated
        #[arg(long, default_value_t = false)]
        static_pin: bool,

        /// Do not auto-open the host web UI window
        #[arg(long, default_value_t = false)]
        no_open: bool,

        /// Disable UDP broadcast discovery
        #[arg(long, default_value_t = false)]
        no_discovery: bool,
    },

    /// Send files or entire folders using end-to-end encrypted X25519 + ChaCha20-Poly1305
    Send {
        /// Receiver IP or IP:peer_port (e.g. 192.168.43.1 or 192.168.43.1:45892)
        target: String,

        /// Files or folders to send
        #[arg(required = true)]
        paths: Vec<PathBuf>,

        /// 6-digit one-time PIN displayed on the receiver
        #[arg(long)]
        pin: String,

        /// Sender display name
        #[arg(short, long)]
        name: Option<String>,

        /// Chunk size in KiB (default 1024 = 1 MiB)
        #[arg(long, default_value_t = 1024)]
        chunk_kib: usize,
    },

    /// Discover nearby BeamDrop devices on the current hotspot or Wi-Fi LAN
    Discover {
        /// Seconds to listen for UDP beacons
        #[arg(short, long, default_value_t = 4)]
        timeout: u64,
    },

    /// Print the detected hotspot IP addresses and a terminal QR code
    Qr {
        #[arg(long, default_value_t = DEFAULT_HTTP_PORT)]
        port: u16,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    attach_parent_console_if_cli();
    let double_clicked = std::env::args_os().len() == 1;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();

    match cli.command.unwrap_or(Commands::Serve {
        port: DEFAULT_HTTP_PORT,
        peer_port: DEFAULT_PEER_PORT,
        discovery_port: DEFAULT_DISCOVERY_PORT,
        dir: None,
        name: None,
        share: Vec::new(),
        require_approval: false,
        static_pin: false,
        no_open: false,
        no_discovery: false,
    }) {
        Commands::Serve {
            port,
            peer_port,
            discovery_port,
            dir,
            name,
            share,
            require_approval,
            static_pin,
            no_open,
            no_discovery,
        } => {
            let mut config = BeamDropConfig::default();
            config.http_port = port;
            config.peer_port = peer_port;
            config.discovery_port = discovery_port;
            config.receive_dir = dir.unwrap_or_else(default_receive_dir);
            if let Some(n) = name {
                config.device_name = n;
            }
            config.require_manual_approval = require_approval;
            config.auto_rotate_pin = !static_pin;
            config.enable_discovery = !no_discovery;
            config.chunk_size = DEFAULT_CHUNK_SIZE;

            let node = RunningNode::start(config).await?;
            for p in share {
                match node.state.transfers.register_shared_path(&p).await {
                    Ok(items) => println!("Shared {} file(s) from {}", items.len(), p.display()),
                    Err(e) => eprintln!("Warning: could not share {}: {}", p.display(), e),
                }
            }

            let status = node.status().await;
            let local_url = format!("http://127.0.0.1:{}/", status.http_port);

            if !double_clicked {
                println!();
                println!("  BeamDrop is running offline");
                println!("  ──────────────────────────────────────────────");
                println!("  Host UI      : {}", local_url);
                println!("  Hotspot URL  : {}", status.connect_url);
                println!("  One-time PIN : {} {}", &status.pin[..3], &status.pin[3..]);
                println!("  Peer E2E TCP : port {} (X25519 + ChaCha20-Poly1305)", status.peer_port);
                println!("  Save folder  : {}", status.receive_dir);
                if !status.interfaces.is_empty() {
                    println!("  Interfaces   :");
                    for iface in &status.interfaces {
                        println!("    • {} ({}) — {}", iface.ip, iface.name, iface.label);
                    }
                } else {
                    println!("  Interfaces   : Turn on Wi-Fi / hotspot to connect nearby devices.");
                }
                println!("  ──────────────────────────────────────────────");
                if let Ok(qr) = render_terminal_qr(&status.pair_url) {
                    println!("\n  Scan with phone camera to open & pair instantly:\n");
                    for line in qr.lines() {
                        println!("  {}", line);
                    }
                }
                println!("  Press Ctrl+C to stop.\n");
            }

            let mut app_window_child = None;
            if !no_open {
                app_window_child = launch_app_window(&local_url);
                if app_window_child.is_none() {
                    let _ = open::that_detached(&local_url);
                }
            }

            let mut shutdown_rx = node.subscribe_shutdown();

            // On Windows double-click app-window launch, shut down cleanly when the user closes the window.
            if let Some(mut child) = app_window_child {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = shutdown_rx.recv() => {}
                    _ = tokio::task::spawn_blocking(move || {
                        let _ = child.wait();
                    }) => {}
                }
            } else {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = shutdown_rx.recv() => {}
                }
            }

            if !double_clicked {
                println!("\nStopping BeamDrop…");
            }
            node.shutdown().await;
        }

        Commands::Send {
            target,
            paths,
            pin,
            name,
            chunk_kib,
        } => {
            let opts = PeerSendOptions {
                target_addr: target,
                pin,
                sender_name: name.unwrap_or_else(default_device_name),
                sender_id: format!("cli-{}", std::process::id()),
                paths,
                chunk_size: chunk_kib.saturating_mul(1024),
            };

            println!("Establishing encrypted X25519 + ChaCha20-Poly1305 session…");
            let mut last_print = 0u64;
            let result = send_encrypted_to_peer(opts, None, |p| {
                let pct = if p.total_bytes > 0 {
                    (p.bytes_sent * 100) / p.total_bytes
                } else {
                    100
                };
                if pct != last_print || p.bytes_sent == p.total_bytes {
                    last_print = pct;
                    print!(
                        "\r  [{:>3}%] {} — {:.1} MB/s    ",
                        pct,
                        p.current_file,
                        p.speed_bps / (1024.0 * 1024.0)
                    );
                    let _ = std::io::stdout().flush();
                }
            })
            .await?;

            println!();
            println!(
                "Done! Sent {} file(s) ({} bytes, resumed {} bytes) to {} in {:.2}s — SHA-256 verified.",
                result.files_sent,
                result.total_bytes,
                result.resumed_bytes,
                result.peer_name,
                result.elapsed_secs
            );
        }

        Commands::Discover { timeout } => {
            println!("Scanning local hotspot / Wi-Fi for BeamDrop devices ({}s)…", timeout);
            let peers = discover_once(Duration::from_secs(timeout)).await;
            if peers.is_empty() {
                println!("No BeamDrop devices found.");
                println!("Tip: If mobile hotspot client isolation blocks broadcasts, pass the gateway IP directly (e.g. 192.168.43.1).");
            } else {
                for peer in peers {
                    println!(
                        "  • {} ({}) — {} (web :{}, encrypted peer :{}) [{}]",
                        peer.device_name,
                        peer.platform,
                        peer.ip,
                        peer.http_port,
                        peer.peer_port,
                        peer.discovered_via
                    );
                }
            }
        }

        Commands::Qr { port } => {
            let ifaces = detect_network_interfaces();
            let ip = ifaces
                .first()
                .map(|i| i.ip.clone())
                .unwrap_or_else(|| "127.0.0.1".to_string());
            let url = format!("http://{}:{}/", ip, port);
            println!("URL: {}", url);
            let qr = render_terminal_qr(&url)?;
            println!("{}", qr);
        }
    }

    Ok(())
}
