use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use beamshare_core::settings::AppSettings;
use beamshare_core::{BeamshareEngine, BeamshareEvent};
use clap::{Parser, Subcommand};
use tokio::io::{AsyncBufReadExt, BufReader};
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "beamshare",
    version,
    about = "Beamshare — peer-to-peer wireless file sharing (mDNS + TLS + receiver approval + SHA-256)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Enable visibility and wait for incoming transfer requests (prompts Accept/Reject)
    Receive {
        #[arg(short, long)]
        name: Option<String>,
        #[arg(short, long)]
        dir: Option<PathBuf>,
        #[arg(long, default_value_t = 47700)]
        port: u16,
    },
    /// Discover nearby Beamshare devices via mDNS/DNS-SD and UDP fallback
    Discover {
        #[arg(short, long, default_value_t = 4)]
        timeout: u64,
    },
    /// Send one or more files/folders directly to a receiver over TLS
    Send {
        /// Receiver IP:port (e.g. 192.168.43.1:47700)
        target: String,
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Optional TLS SHA-256 fingerprint prefix from discovery
        #[arg(long)]
        fingerprint: Option<String>,
        #[arg(short, long)]
        name: Option<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();
    match cli.command {
        Command::Receive { name, dir, port } => {
            let mut settings = AppSettings::default();
            if let Some(n) = name {
                settings.device_name = n;
            }
            if let Some(d) = dir {
                settings.download_dir = d;
            }
            settings.transfer_port = port;
            settings.visibility_enabled = true;

            let engine = BeamshareEngine::start_in_memory(settings).await?;
            let status = engine.status().await;
            println!(
                "Beamshare receiving as '{}' on port {} (TLS fp: {})",
                status.device_name, status.transfer_port, status.cert_fingerprint
            );
            println!("Saving accepted files to: {}", status.download_dir);
            println!("Local IPs: {}", status.local_ips.join(", "));
            println!("Press Ctrl+C to stop.");

            let mut events = engine.subscribe();
            let stdin = BufReader::new(tokio::io::stdin());
            let mut lines = stdin.lines();
            let mut pending_id: Option<String> = None;

            loop {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => break,
                    Ok(ev) = events.recv() => {
                        match ev {
                            BeamshareEvent::IncomingRequest { request } => {
                                println!(
                                    "\nIncoming request from {} ({}): {} file(s), {} bytes",
                                    request.sender_name,
                                    request.sender_ip,
                                    request.files.len(),
                                    request.total_bytes
                                );
                                print!("Accept transfer? [y/N]: ");
                                let _ = std::io::stdout().flush();
                                pending_id = Some(request.request_id);
                            }
                            BeamshareEvent::IncomingRequestCleared { reason, .. } => {
                                pending_id = None;
                                println!("Request cleared: {reason}");
                            }
                            BeamshareEvent::TransferProgress { transfer } => {
                                let pct = if transfer.total_bytes > 0 {
                                    (transfer.bytes_transferred * 100) / transfer.total_bytes
                                } else {
                                    100
                                };
                                print!("\rReceiving [{:>3}%] {} ({:.1} MB/s)   ", pct, transfer.current_file, transfer.speed_bps / 1_048_576.0);
                                let _ = std::io::stdout().flush();
                            }
                            BeamshareEvent::TransferCompleted { transfer } => {
                                println!("\nCompleted! Received {} file(s) from {} (SHA-256 verified).", transfer.files.len(), transfer.peer_name);
                            }
                            BeamshareEvent::TransferCancelled { reason, .. } => {
                                println!("\nCancelled: {reason}");
                            }
                            BeamshareEvent::TransferFailed { error, .. } => {
                                println!("\nFailed: {error}");
                            }
                            _ => {}
                        }
                    }
                    Ok(Some(line)) = lines.next_line() => {
                        if let Some(req_id) = pending_id.take() {
                            let accept = matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes");
                            let _ = engine.respond_to_request(&req_id, accept).await;
                        }
                    }
                }
            }
            engine.shutdown().await;
        }
        Command::Discover { timeout } => {
            let mut s = AppSettings::default();
            s.transfer_port = 0;
            let engine = BeamshareEngine::start_in_memory(s).await?;
            println!("Discovering Beamshare devices ({timeout}s)...");
            tokio::time::sleep(Duration::from_secs(timeout)).await;
            let devs = engine.list_devices().await;
            if devs.is_empty() {
                println!("No visible Beamshare devices found.");
            } else {
                for d in devs {
                    println!(
                        "  • {} ({}) — {}:{} [via {}] fp={}",
                        d.device_name,
                        d.platform,
                        d.ip,
                        d.port,
                        d.discovered_via,
                        d.cert_fingerprint.unwrap_or_else(|| "none".into())
                    );
                }
            }
            engine.shutdown().await;
        }
        Command::Send {
            target,
            paths,
            fingerprint,
            name,
        } => {
            let mut s = AppSettings::default();
            s.transfer_port = 0;
            if let Some(n) = name {
                s.device_name = n;
            }
            let engine = BeamshareEngine::start_in_memory(s).await?;
            let (ip, port) = if let Some((h, p)) = target.rsplit_once(':') {
                (h.to_string(), p.parse::<u16>()?)
            } else {
                (target, 47700)
            };
            let files = engine.inspect_files(&paths)?;
            println!("Sending {} file(s) to {}:{} over TLS...", files.len(), ip, port);

            let mut evs = engine.subscribe();
            let printer = tokio::spawn(async move {
                while let Ok(ev) = evs.recv().await {
                    match ev {
                        BeamshareEvent::SenderStatus { message, .. } => println!("  {message}"),
                        BeamshareEvent::TransferProgress { transfer } => {
                            let pct = if transfer.total_bytes > 0 {
                                (transfer.bytes_transferred * 100) / transfer.total_bytes
                            } else {
                                100
                            };
                            print!("\r  [{:>3}%] {} ({:.1} MB/s)   ", pct, transfer.current_file, transfer.speed_bps / 1_048_576.0);
                            let _ = std::io::stdout().flush();
                        }
                        _ => {}
                    }
                }
            });

            let snap = engine
                .connections
                .send_files(
                    Uuid::new_v4().to_string(),
                    ip.clone(),
                    port,
                    ip,
                    fingerprint,
                    files,
                )
                .await?;
            printer.abort();
            println!("\nDone! Sent {} file(s), SHA-256 verified.", snap.files.len());
            engine.shutdown().await;
        }
    }
    Ok(())
}
