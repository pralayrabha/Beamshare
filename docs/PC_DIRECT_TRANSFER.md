# PC Direct Transfer (X-Share Android → Windows File Explorer)

**PC Direct Transfer** lets Android users send selected files directly to a Windows 10/11 PC using Windows File Explorer (or any modern browser) **without installing X-Share or any client software on Windows**.

It lives inside the **3-bar menu** of the X-Share Android app and reuses the existing Rust native library (`libandroid_server.so`).

---

## Sharing Sources

PC Direct Transfer supports three strictly read-only sharing sources inside the **3-bar menu**:

1. **Files** — Pick one or more specific files via Android Storage Access Framework (`OpenMultipleDocuments`). **No All Files Access required.**
2. **Folder** — Pick any folder tree (`OpenDocumentTree`). Uses direct filesystem reading when a readable local path resolves, or falls back transparently to lazy SAF `DocumentsContract` directory listing (`PcDirectBridge.listTreeDirJson`) — **works even without All Files Access.**
3. **Storage** — Share entire internal storage (`/storage/emulated/0`) lazily over WebDAV + browser breadcrumbs. Requires **All Files Access (`MANAGE_EXTERNAL_STORAGE`)** on Android 11+; protected by canonicalized path-traversal and symlink-escape blocking (`path_guard`).

*(In **Folder** and **Storage** modes, the session stays mounted and browsable until you tap **Stop Sharing** or the 30-minute TTL expires. In **Files** mode, the UI moves to **Completed** once every selected file finishes downloading.)*

---

## Architecture

| Layer | File | Responsibility |
| --- | --- | --- |
| **UI (5 screens)** | [`PcDirectTransferScreen.kt`](../android-app/app/src/main/java/app/beamshare/explorer/PcDirectTransferScreen.kt) | Send to PC (**Files / Folder / Storage** selector + 1/2/4 MiB buffer chips), Connection Mode (with Mobile Hotspot reminder popup when OFF), Waiting for Windows (simple `http://ip:port/` address, no radar, no username/password), Active Transfer, Completed |
| **Service & lifecycle** | [`PcDirectService.kt`](../android-app/app/src/main/java/app/beamshare/explorer/PcDirectService.kt) | `dataSync` foreground service, persistent notification with Stop action, `PARTIAL_WAKE_LOCK`, `WIFI_MODE_FULL_LOW_LATENCY` lock, `ConnectivityManager.NetworkCallback`, 30-min TTL, clean stop on `onTaskRemoved`/`onDestroy` |
| **Hotspot / IP discovery** | [`HotspotController.kt`](../android-app/app/src/main/java/app/beamshare/explorer/HotspotController.kt) | Detects active Mobile Hotspot with zero permissions (`isWifiApEnabled`/`getWifiApState` + strict SoftAP interface check) and reuses it directly; falls back to `WifiManager.startLocalOnlyHotspot` (API 26+) only if hotspot is OFF and user taps Continue |
| **JNI bridge** | [`PcDirectBridge.kt`](../android-app/app/src/main/java/app/beamshare/explorer/PcDirectBridge.kt) | Calls Rust JNI functions, opens SAF `content://` URIs via `ContentResolver.openFileDescriptor(uri, "r")?.detachFd()`, and lists SAF `OpenDocumentTree` subfolders lazily via `listTreeDirJson` |
| **Rust FTP + WebDAV engine** | [`ftp.rs`](../crates/android_server/src/ftp.rs) & [`webdav.rs`](../crates/android_server/src/webdav.rs) | Anonymous read-only passive-mode **FTP** (`PASV`/`EPSV`, `LIST`, `MLSD`, `SIZE`, `MDTM`, `RETR`, `REST`) for native Windows File Explorer address-bar browsing (no browser redirect!) + companion HTTP/WebDAV browser fallback, reusable bounded 1–4 MiB buffers, host history event queue |

---

## Android Permissions

Declared in [`AndroidManifest.xml`](../android-app/app/src/main/AndroidManifest.xml):

- `INTERNET`, `ACCESS_NETWORK_STATE`, `ACCESS_WIFI_STATE`, `CHANGE_WIFI_STATE`
- `NEARBY_WIFI_DEVICES` (`neverForLocation`, API 33+) — used for `LocalOnlyHotspot` fallback on Android 13+
- `ACCESS_FINE_LOCATION` / `ACCESS_COARSE_LOCATION` — only requested if you choose to start a Local-Only Hotspot when system Mobile Hotspot is OFF (some Android 13+ OEM ROMs still enforce location permission for `startLocalOnlyHotspot`; already-ON Mobile Hotspot requires **zero** location permission)
- `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_DATA_SYNC`, `POST_NOTIFICATIONS`, `WAKE_LOCK`
- `MANAGE_EXTERNAL_STORAGE` — optional, only needed for **Storage** mode (`/storage/emulated/0`). **Files** and **Folder** modes work via Storage Access Framework without it.

---

## Security & Protocol Trade-offs

- **Strictly scoped & read-only:** Only the chosen files, folder tree, or explicitly approved storage root are exposed. Mutating FTP commands (`STOR`, `DELE`, `MKD`, `RMD`, `RNFR`, `RNTO`) return `550 Read-only share`, and mutating WebDAV verbs (`PUT`, `POST`, `DELETE`, `MKCOL`, `MOVE`, `COPY`, `PROPPATCH`, `LOCK`, `UNLOCK`, `PATCH`) return `403 Forbidden`. Path traversal and symlink escapes are strictly blocked.
- **No username/password prompt (trusted LAN/hotspot only):** For frictionless File Explorer and browser access, PC Direct Transfer allows anonymous FTP and passwordless HTTP fallback on the local network. The connection address and hotspot credentials hide automatically once a PC connects, public client IPs are rejected (`is_allowed_local_ip`), and sessions auto-expire after 30 minutes.
- **Why FTP for Windows File Explorer?** Pasting `http://<ip>:<port>/` into the Windows File Explorer address bar launches the default web browser instead of opening a folder. Pasting `ftp://<ip>:<port>/` opens natively inside Windows File Explorer with no 50 MB WebClient cap! (Unrooted Android cannot bind port `21` or SMB port `445`, so X-Share defaults to `ftp://<ip>:2121/`.)

---

## Connecting from Windows 10 / 11

### Option A — Windows File Explorer (FTP, Recommended)
1. If using **Android Hotspot** mode, turn on your Mobile Hotspot (if off, X-Share shows a reminder popup with **Open Hotspot Settings** and **Continue**) and connect Windows to it.
2. Copy the displayed **File Explorer Address** (`ftp://<ip>:2121/`).
3. Click the **Windows File Explorer address bar**, paste `ftp://<ip>:2121/`, and press **Enter** — opens directly inside File Explorer with no username, password, browser redirect, or 50 MB cap. Once connected, X-Share hides the address on Android and logs downloaded files in **History**.

### Option B — Browser Fallback
Open the fallback `http://<ip>:<port>/` address (listed inside the expandable tips card) in Microsoft Edge or Google Chrome to download directly in a web browser with byte-range resume support.

### Guest Wi-Fi / Firewall Troubleshooting
- Public/guest Wi-Fi networks often enable **AP / Client Isolation**, blocking direct device-to-device traffic. Switch to **Android Hotspot** mode when that happens.
- If Windows prompts for firewall access, allow communication on the **Private** network profile.

---

## Build & Automated Verification

```bash
# 1. Unit & integration tests (Rust workspace)
cargo test -p shared -p android_server --locked
cargo check -p windows_client --locked

# 2. Cross-compile native library for Android (requires Android NDK + cargo-ndk)
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 \
  -o android-app/app/src/main/jniLibs build --release -p android_server

# 3. Build Android APK
cd android-app && ./gradlew assembleDebug
```

---

## Performance Target & Hardware Test Matrix

- **Target ceiling:** `500 MB/s` (no artificial throttling; `TCP_NODELAY`, `4 MiB` `SO_SNDBUF`, `2 MiB` `SO_RCVBUF`, reusable 4× `1–4 MiB` zero-copy `Bytes::from_owner` pool, direct detached kernel FD reads).
- **Important:** `500 MB/s` is an unthrottled engineering ceiling — real throughput depends on Android UFS storage read speed, Wi-Fi 5/6/6E radio link rate, Windows WebClient vs browser stack, and PC SSD write speed. **No real-hardware throughput number is claimed yet** because this VM has no physical Android or Windows hardware.

| Test Case | Status | Measured MB/s | CPU / RAM Notes |
| --- | --- | --- | --- |
| Rust WebDAV `OPTIONS` / `PROPFIND` / Digest / Basic / passwordless / `Range` / `403` read-only / public-IP block | Verified (`cargo test -p android_server`) | Loopback unit test only | Passed |
| Android APK compile & link (`libandroid_server.so` + Compose UI) | Verified via GitHub Actions | N/A | See release build |
| Android hotspot detection across OEM ROMs & reminder popup | **Needs physical hardware** | N/A | — |
| Android hotspot → Windows 10/11 File Explorer (passwordless `http://ip:port/`) | **Needs physical hardware** | Not measured | — |
| Existing Wi-Fi → Windows 10/11 (File Explorer & Edge/Chrome) | **Needs physical hardware** | Not measured | — |
| Large files (1 GB – 100 GB, browser fallback & byte-range resume) | **Needs physical hardware** | Not measured | — |
| Multiple simultaneous downloads | **Needs physical hardware** | Not measured | — |
| Interrupted transfer / Wi-Fi disconnect | **Needs physical hardware** | Not measured | — |
| Screen-off transfer stability (`WakeLock` + `WifiLock`) | **Needs physical hardware** | Not measured | — |
