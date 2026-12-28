# Beamshare

Beamshare is a cross-platform, peer-to-peer wireless file sharing application inspired by Google Quick Share. It transfers files directly over a local Wi-Fi network or mobile hotspot without internet access or third-party cloud storage.

## Download

Direct, always-up-to-date downloads (no GitHub sign-in required) are published automatically on the **[Latest Release](https://github.com/pralayrabha/Beamshare/releases/latest)** page:

| App | Platform | Download |
| --- | --- | --- |
| **Beamshare** *(recommended)* | Android (APK) | [Beamshare-Android.apk](https://github.com/pralayrabha/Beamshare/releases/latest/download/Beamshare-Android.apk) |
| **Beamshare** *(recommended)* | Windows (Installer) | [Beamshare-Windows-x64-Setup.exe](https://github.com/pralayrabha/Beamshare/releases/latest/download/Beamshare-Windows-x64-Setup.exe) |
| **Beamshare** | Windows (MSI) | [Beamshare-Windows-x64.msi](https://github.com/pralayrabha/Beamshare/releases/latest/download/Beamshare-Windows-x64.msi) |
| **Beamshare** | Windows (Portable `.exe`) | [Beamshare-Windows-x64-Portable.exe](https://github.com/pralayrabha/Beamshare/releases/latest/download/Beamshare-Windows-x64-Portable.exe) |
| **Beamshare** | Linux (AppImage) | [Beamshare-Linux-x64.AppImage](https://github.com/pralayrabha/Beamshare/releases/latest/download/Beamshare-Linux-x64.AppImage) |
| **Beamshare** | Linux (`.deb`) | [Beamshare-Linux-x64.deb](https://github.com/pralayrabha/Beamshare/releases/latest/download/Beamshare-Linux-x64.deb) |
| Standalone Explorer *(optional)* | Android (APK) | [RustPhoneLink-Android.apk](https://github.com/pralayrabha/Beamshare/releases/latest/download/RustPhoneLink-Android.apk) |
| Standalone Explorer *(optional)* | Windows (`.exe`) | [RustPhoneLink-Windows-x64.exe](https://github.com/pralayrabha/Beamshare/releases/latest/download/RustPhoneLink-Windows-x64.exe) |
| Standalone Explorer *(optional)* | Linux | [RustPhoneLink-Linux-x64](https://github.com/pralayrabha/Beamshare/releases/latest/download/RustPhoneLink-Linux-x64) |

> **Beamshare** already includes **Send/Receive Files**, **History**, and **Android File Access** (file browser + live video/audio/photo streaming in the 3-bar menu). Only install the optional Standalone Explorer if you want the tiny `egui` desktop client or Android's background Foreground Service.

## Architecture

The networking and file-transfer engine lives in a reusable Rust library (`beamshare-core`) decoupled from the UI so Windows, Linux, Android (via Tauri 2), and the headless CLI share identical protocol, security, and transfer logic.

```text
beamshare/
├── crates/
│   ├── beamshare-core/src/        # Reusable Rust networking & transfer engine
│   │   ├── device_discovery.rs    # mDNS/DNS-SD (_beamshare._tcp.local.), UDP fallback, manual IP, BLE status
│   │   ├── device_identity.rs     # Persistent device ID & self-signed TLS certificate identity
│   │   ├── connection_manager.rs  # TLS 1.3 TCP server/client, approval handshake, cancel & progress
│   │   ├── pairing_manager.rs     # Explicit receiver approval queue & 256-bit CSPRNG session tokens
│   │   ├── file_picker.rs         # File/folder metadata, MIME labels, traversal-safe path sanitization
│   │   ├── transfer_manager.rs    # Chunked resume bitmaps (.beamshare-partial/), cancel cleanup vs resume
│   │   ├── transfer_protocol.rs   # Length-prefixed JSON control & binary chunk framing over TLS
│   │   ├── encryption.rs          # rustls + tokio-rustls + rcgen TLS 1.3 with SHA-256 fingerprint pinning
│   │   ├── file_verification.rs   # Streaming SHA-256 calculation & constant-time digest comparison
│   │   ├── notification_manager.rs# Unified real-time event & notification broadcast bus
│   │   ├── settings.rs            # Persistent app preferences (device name, download dir, theme, ports)
│   │   └── lib.rs                 # BeamshareEngine facade
│   └── beamshare-cli/             # Headless CLI for scripting & two-device testing
├── src/                           # user_interface (React + TypeScript + Tailwind CSS v4)
│   ├── api/beamshare.ts           # Typed Tauri 2 IPC & event bridge (with browser preview fallback)
│   ├── components/
│   │   ├── MainScreen.tsx         # Logo, Send/Receive actions, visibility toggle, nearby devices
│   │   ├── SendScreen.tsx         # File review → discovery → waiting approval → live progress + Cancel
│   │   ├── ReceiveScreen.tsx      # Visibility toggle → Accept/Reject prompt → live progress + Cancel
│   │   ├── SettingsModal.tsx      # Device name, download folder, theme, TLS fingerprint & BLE info
│   │   ├── Logo.tsx               # Beamshare emblem
│   │   └── Toast.tsx              # Real-time status & cancellation notifications
│   ├── types.ts                   # Shared TypeScript event & transfer types
│   └── App.tsx                    # App shell, theme switcher, real-time event wiring
├── src-tauri/                     # Tauri 2 desktop (Windows/Linux) & Android wrapper
│   ├── src/lib.rs                 # Mobile/desktop entry point, Tauri commands & event forwarding
│   ├── src/main.rs                # Desktop binary (hides console window on Windows release builds)
│   ├── capabilities/default.json  # Core, dialog, and notification permissions
│   ├── icons/                     # Generated PNG & ICO app icons
│   └── tauri.conf.json            # Bundle, window, and CSP configuration
└── .github/workflows/build.yml    # CI: Rust P2P tests, frontend build, Linux/Windows/Android builds
```

## Workflows

**Sender**
1. Click **Send Files** and pick one or more files or folders.
2. Review selected file names, types, sizes, remove individual items, and check the total size.
3. Click **Connect to Receiver** to discover nearby Beamshare devices (mDNS/DNS-SD + UDP hotspot broadcast fallback + optional manual IP entry).
4. Select a receiver to send an encrypted connection request.
5. Wait for explicit receiver acceptance (or press **Cancel (X)** at any stage).
6. Watch real-time chunked transfer progress, speed, ETA, and SHA-256 verification.

**Receiver**
1. Click **Receive Files** and enable **Device visibility**.
2. Review incoming requests showing sender name, device IP, file count, file list, and total size.
3. Click **Accept** or **Reject (X)**. Beamshare never auto-accepts files without receiver permission.
4. Track live incoming transfer progress (with **Cancel** control) until saved and verified in your download folder.

**Cancellation vs. Interruption**
- **Explicit Cancel / Reject:** immediately stops transmission, notifies the peer, and deletes incomplete `.beamshare-partial/` temporary files.
- **Unexpected network drop:** notifies the sender with an error and preserves partial `.part` + `.json` resume state so re-sending can resume verified chunks safely.

## Security Model

- **Encrypted transport:** Direct peer-to-peer TLS 1.3 via `rustls` / `tokio-rustls` (`ring` backend).
- **Certificate fingerprint pinning:** Discovered devices advertise their SHA-256 TLS certificate fingerprint; outbound connections verify it in constant time via `subtle`.
- **Mandatory receiver consent:** Inbound TCP connections are silently dropped when visibility is off, and accepted connections block on a pending user approval queue until explicitly accepted.
- **Session authentication:** Accepted transfers receive a 256-bit CSPRNG session token checked in constant time on protocol messages.
- **Integrity & path safety:** Files are hashed incrementally with SHA-256 and verified on completion. Incoming paths reject traversal (`..`), drive letters, control characters, and reserved Windows names; collisions auto-rename safely.
- **No cloud uploads:** All traffic stays on the direct local link (default TCP `47700`, UDP discovery fallback `47701`).

> **Note on Bluetooth Low Energy (BLE):** `device_discovery::ble_discovery_status()` currently reports BLE as unavailable until platform-native WinRT/BlueZ/Android Bluetooth bridges are wired in. Discovery uses mDNS/DNS-SD (`_beamshare._tcp.local.`), UDP local-broadcast fallback (for offline hotspots blocking multicast), and manual IP:port entry.

## Dependencies

- **Rust core (`beamshare-core`):** `tokio`, `tokio-util`, `rustls`, `tokio-rustls`, `rcgen`, `mdns-sd`, `if-addrs`, `sha2`, `subtle`, `rand`, `zeroize`, `serde`, `serde_json`, `mime_guess`, `dirs`, `hex`, `uuid`, `thiserror`, `tracing`.
- **CLI (`beamshare-cli`):** `clap`, `anyhow`, `tracing-subscriber`, `tokio`, `uuid`.
- **Desktop/Android shell (`src-tauri`):** `tauri` v2, `tauri-plugin-dialog`, `tauri-plugin-notification`.
- **Frontend UI:** `react`, `react-dom`, `lucide-react`, `tailwindcss` v4 (`@tailwindcss/vite`), `typescript`, `vite`, `@tauri-apps/api`, `@tauri-apps/cli`.

## Build & Installation Commands

### Prerequisites
- Rust stable toolchain (`rustup`)
- Node.js 20+ and `npm`

### 1. Run Core Rust Tests & Build CLI (Any OS)
```bash
cargo test --workspace
cargo build --release --bin beamshare
```

### 2. Frontend Setup & Production Build
```bash
npm install
npm run build
```

### 3. Linux Desktop App (`.AppImage` / `.deb`)
Install Tauri system libraries (Ubuntu/Debian):
```bash
sudo apt-get update
sudo apt-get install -y libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libxdo-dev libssl-dev
```
Build:
```bash
npx tauri build
```
Outputs are created under `src-tauri/target/release/bundle/`.

### 4. Windows Desktop App (`.exe` / `.msi`)
Install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) (Desktop development with C++) and [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) (preinstalled on Windows 10/11). Then run:
```powershell
npm install
npx tauri build
```
The release executable uses `windows_subsystem = "windows"` so it launches cleanly with no terminal popup. Installers appear under `src-tauri\target\release\bundle\`.

### 5. Android APK (`.apk`)
Install Android Studio / SDK (`platforms;android-35`, `build-tools;35.0.0`, `ndk;27.2.12479018`), Java 17, and set `ANDROID_HOME` / `NDK_HOME`. Then run:
```bash
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
npm install
npx tauri android init --ci
npx tauri android build --debug --apk --target aarch64
```
The APK is written under `src-tauri/gen/android/app/build/outputs/apk/`.

## Testing Transfers Between Two Devices

You can verify real TLS peer-to-peer transfers using either the Tauri app or the headless CLI on two devices connected to the same Wi-Fi network or mobile hotspot:

1. **On Receiver device:**
   ```bash
   ./target/release/beamshare receive --name "Phone" --dir ./received
   ```
   Note the printed IP, port (`47700`), and TLS fingerprint prefix.

2. **On Sender device (optional discovery check):**
   ```bash
   ./target/release/beamshare discover --timeout 4
   ```

3. **On Sender device (send files):**
   ```bash
   ./target/release/beamshare send 192.168.43.1:47700 ./photo.jpg ./notes.pdf --fingerprint <PREFIX>
   ```

4. On Receiver, type `y` and press Enter to accept (or `n` to reject). Both sides display live transfer progress and confirm SHA-256 verification on completion.

---

## Wireless File Explorer (Phone Link-Style Offline Mode)

Alongside Beamshare's quick Send/Receive workflow, the workspace includes an offline local-network Android-to-Windows file explorer built primarily in Rust (no internet, no cloud):

- **`crates/shared`** — `FileEntry` (`name`, `path`, `is_dir`, `size`, `modified_timestamp`), `ApiErrorBody`, `FileExplorerError`, constants (`_rustphonelink._tcp.local.`, port `8080`, `X-Auth-Pin`), and path sanitization helpers.
- **`crates/android_server`** (`cdylib` + `rlib`) — Tokio + Axum HTTP server (`0.0.0.0:8080`) with constant-time `X-Auth-Pin` auth middleware on `/api/*`, canonicalized path traversal & symlink escape blocking inside `/storage/emulated/0`, mDNS broadcasting (`_rustphonelink._tcp.local.`), and JNI exports (`startServer`, `stopServer`):
  - `GET /api/files?path=<rel_path>` — directory listing as JSON `Vec<FileEntry>`
  - `GET /api/download?path=<rel_path>` — streaming via `tower_http::services::ServeFile` (automatic HTTP Range support for video scrubbing)
  - `POST /api/upload?path=<rel_path>` — streaming multipart uploads straight to disk (zero whole-file RAM buffering, atomic rename)
  - `DELETE /api/delete?path=<rel_path>` — deletes a file or empty directory (`409 Conflict` for non-empty dirs)
- **`android-app/`** — minimal Kotlin + Jetpack Compose wrapper requesting `MANAGE_EXTERNAL_STORAGE`, running a Foreground Service with a persistent notification (`System.loadLibrary("android_server")`), holding a Wi-Fi `MulticastLock` for mDNS, and showing the phone's IP, port, and generated 6-digit PIN.
- **`crates/windows_client`** — native `eframe`/`egui` desktop GUI with automatic mDNS discovery (`_rustphonelink._tcp.local.`), manual IP fallback, 6-digit PIN login prompt, interactive folder breadcrumbs, file list (name, size, modified date), double-click download & open, drag-and-drop streaming upload from Windows Explorer, and delete confirmation dialog.

### Build Commands (Wireless File Explorer)

```bash
# Run shared & android_server security/HTTP integration tests
cargo test -p shared -p android_server

# Build native Windows/Linux desktop client (eframe/egui)
cargo build --release -p windows_client

# Cross-compile libandroid_server.so for Android via cargo-ndk & build APK
rustup target add aarch64-linux-android
cargo install cargo-ndk
cargo ndk -t arm64-v8a -o android-app/app/src/main/jniLibs build --release -p android_server
cd android-app && gradle assembleDebug
```
