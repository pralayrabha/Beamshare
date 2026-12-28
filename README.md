# BeamDrop

**Offline mobile hotspot & Wi-Fi file transfer** built in pure Rust with a zero-install embedded web UI. Transfer single files, multiple files, or entire folder trees between **Android** and **Windows** with **no router and no internet required**.

## Features

- **Pure Rust Core (`beamdrop-core`)** — zero OpenSSL or C dependencies, compiles cleanly for Windows, Android, and Linux.
- **Zero-Install Local Web UI** — embedded directly inside the binary (zero CDNs, zero external fonts/scripts). Any phone or PC browser connected to the hotspot can send and download files immediately.
- **QR Code & Manual IP Pairing** — crisp offline SVG QR code in the web UI + Unicode block-art QR code in the terminal. Detects mobile hotspot subnets automatically (`192.168.43.x`, `192.168.137.x`, `172.20.10.x`, `192.168.42.x`) and probes the hotspot gateway `.1` even when UDP broadcasts are blocked.
- **One-Time 6-Digit PIN & Security Controls** — CSPRNG 6-digit PIN + 256-bit single-use QR pairing token, constant-time checks, brute-force lockout with automatic PIN rotation after 5 wrong attempts, optional manual host Approve/Reject banner, and strict loopback host-admin separation.
- **Encrypted Peer-to-Peer Mode** — native TCP protocol (port `45892`) using ephemeral **X25519** key exchange → **HKDF-SHA256** bound to the 6-digit PIN → per-chunk **ChaCha20-Poly1305** AEAD encryption. The PIN is never transmitted over the network.
- **Multi-File & Recursive Folder Transfer with Resume** — chunked transfer (1 MiB default) persisted in `.beamdrop-incoming/` so interrupted hotspot transfers skip already-received chunks automatically on retry.
- **End-to-End SHA-256 Verification** — full-file and per-chunk SHA-256 validation (including a pure-JS streaming FIPS 180-4 SHA-256 helper so browsers verify digests even on plain `http://` hotspot IPs without `crypto.subtle`).
- **Path Traversal Protection** — rejects `..`, absolute paths, symlinks escaping root, drive prefixes, and Windows reserved device names (`CON`, `NUL`, `COM1`, etc.). Colliding filenames automatically rename (`photo (1).jpg`).

## Quick Start (Windows / Linux)

```bash
# Run the server (opens host web UI + prints QR code & 6-digit PIN)
cargo run --release --bin beamdrop

# Optional flags
beamdrop serve --dir D:\Received --name "Desk-PC" --require-approval --share C:\Docs\Report.pdf
```

1. Turn on **Mobile Hotspot** on your Android phone (mobile data can remain **OFF**) — or **Mobile Hotspot** in Windows Settings.
2. Connect the other device to that hotspot Wi-Fi network.
3. Scan the QR code (or visit the shown `http://192.168.x.x:45891/` URL) and enter the 6-digit PIN if not using the QR link.
4. Drag & drop files or entire folders to transfer.

### Encrypted Peer-to-Peer CLI Send (`X25519 + ChaCha20-Poly1305`)

```bash
# Discover nearby devices on the hotspot
beamdrop discover

# Send files or entire folders encrypted with the receiver's 6-digit PIN
beamdrop send 192.168.43.1:45892 ./Photos ./notes.pdf --pin 482910
```

## Windows Packaging & Firewall

```powershell
# Build single portable windows\dist\beamdrop.exe
.\windows\build-windows.ps1

# If Windows Firewall blocks hotspot phones, run as Administrator:
.\windows\firewall-allow.ps1
```

## Android App Wrapper (`android/` + `crates/beamdrop-android`)

Includes a Kotlin wrapper with:
- **`BeamDropService.kt`** — Foreground Service keeping Rust hotspot transfers alive when the screen locks.
- **`HotspotHelper.kt`** — Uses Android's offline `LocalOnlyHotspot` API (with a fallback button to open Mobile Hotspot settings).
- **`MainActivity.kt`** — Embedded WebView with multi-file picker loading the local BeamDrop host UI.

Build with `cargo-ndk` + Gradle (requires Android NDK; see `.github/workflows/build.yml` for the automated CI build):

```bash
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 -o android/app/src/main/jniLibs build --release -p beamdrop-android
cd android && ./gradlew assembleDebug
```

## Security Model Note

- **Peer-to-Peer (`beamdrop send` / Host UI "Encrypted Send")**: Full end-to-end **X25519 + HKDF-SHA256 + ChaCha20-Poly1305** encryption authenticated by the 6-digit PIN.
- **Zero-Install Browser Mode**: Served over HTTP on the local hotspot IP so mobile and desktop browsers connect with zero certificate warnings. It relies on the hotspot's WPA2/WPA3 Wi-Fi encryption plus BeamDrop's brute-force-locked one-time PIN / 256-bit QR token, `HttpOnly; SameSite=Strict` sessions, host-admin loopback isolation, and end-to-end SHA-256 verification.

## Ports

| Port | Protocol | Purpose |
|------|----------|---------|
| `45890` | UDP | Local hotspot / LAN peer discovery beacons |
| `45891` | TCP | HTTP zero-install web UI, chunked transfers, SSE events |
| `45892` | TCP | End-to-end encrypted native peer transfer (`X25519 + ChaCha20-Poly1305`) |

## License

MIT OR Apache-2.0
