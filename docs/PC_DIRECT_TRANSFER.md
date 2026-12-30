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
| **UI (5 screens)** | [`PcDirectTransferScreen.kt`](../android-app/app/src/main/java/app/beamshare/explorer/PcDirectTransferScreen.kt) | Send to PC (**Files / Folder / Storage** selector + 1/2/4 MiB buffer chips), Connection Mode, Waiting for Windows (radar + credentials + Explorer instructions), Active Transfer, Completed |
| **Service & lifecycle** | [`PcDirectService.kt`](../android-app/app/src/main/java/app/beamshare/explorer/PcDirectService.kt) | `dataSync` foreground service, persistent notification with Stop action, `PARTIAL_WAKE_LOCK`, `WIFI_MODE_FULL_LOW_LATENCY` lock, `ConnectivityManager.NetworkCallback`, 30-min TTL, credential wipe on stop/`onTaskRemoved`/`onDestroy` |
| **Hotspot / IP discovery** | [`HotspotController.kt`](../android-app/app/src/main/java/app/beamshare/explorer/HotspotController.kt) | `WifiManager.startLocalOnlyHotspot` (API 26+), actual SSID/password extraction, dynamic IPv4 polling (never assumes `192.168.43.1`), clean teardown |
| **JNI bridge** | [`PcDirectBridge.kt`](../android-app/app/src/main/java/app/beamshare/explorer/PcDirectBridge.kt) | Calls Rust JNI functions, opens SAF `content://` URIs via `ContentResolver.openFileDescriptor(uri, "r")?.detachFd()`, and lists SAF `OpenDocumentTree` subfolders lazily via `listTreeDirJson` |
| **Rust WebDAV engine** | [`crates/android_server/src/webdav.rs`](../crates/android_server/src/webdav.rs) | Tokio + Axum/Hyper read-only WebDAV (`OPTIONS`, `PROPFIND` Depth 0/1, `HEAD`, `GET`, byte-range `206`/`416`) + hierarchical HTML browser fallback with breadcrumbs, reusable bounded 1–4 MiB buffer pool (`Bytes::from_owner`), Digest Auth (RFC 2617 MD5 `qop="auth"`) + Basic fallback |

---

## Android Permissions

Declared in [`AndroidManifest.xml`](../android-app/app/src/main/AndroidManifest.xml):

- `INTERNET`, `ACCESS_NETWORK_STATE`, `ACCESS_WIFI_STATE`, `CHANGE_WIFI_STATE`
- `NEARBY_WIFI_DEVICES` (`neverForLocation`, API 33+) — required for `LocalOnlyHotspot` on Android 13+
- `ACCESS_FINE_LOCATION` / `ACCESS_COARSE_LOCATION` (`maxSdkVersion="32"`) — required for `LocalOnlyHotspot` on Android 8–12
- `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_DATA_SYNC`, `POST_NOTIFICATIONS`, `WAKE_LOCK`
- `MANAGE_EXTERNAL_STORAGE` — optional, only needed for **Storage** mode (`/storage/emulated/0`). **Files** and **Folder** modes work via Storage Access Framework without it.

---

## Security & Protocol Trade-offs

- **Strictly scoped & read-only:** Only the chosen files, folder tree, or explicitly approved storage root are exposed. Mutating WebDAV verbs (`PUT`, `POST`, `DELETE`, `MKCOL`, `MOVE`, `COPY`, `PROPPATCH`, `LOCK`, `UNLOCK`, `PATCH`) return `403 Forbidden`. Path traversal (`..`, encoded `%2F..%2F`, backslashes, null bytes) and symlink escapes are strictly blocked.
- **Unique session credentials:** Every session generates a random `share-xxxx` username and 12-character password, revoked immediately on stop, expiry (30 min), task removal, or service destroy.
- **HTTP Digest Auth over LAN:** Default Windows 10/11 WebClient (`BasicAuthLevel = 1`) refuses Basic Auth over plain HTTP, so the server challenges with **RFC 2617 HTTP Digest Auth (`qop="auth"`)** first (with a constant-time Basic fallback for browsers/CLI tools).
- **Why not self-signed HTTPS?** An unrooted Android app cannot install a trusted root CA on Windows, so Windows WebClient rejects self-signed HTTPS endpoints. To prevent public exposure, the server binds strictly to the detected private/link-local IPv4 interface and enforces an allow-list rejecting public client IPs (`is_allowed_local_ip`).
- **Why WebDAV instead of SMB2/SMB3?** Unrooted Android apps cannot bind privileged TCP port `445` required by Windows File Explorer's SMB client.

---

## Connecting from Windows 10 / 11

### Option A — Windows File Explorer (WebDAV)
1. If using **Android Hotspot** mode, connect Windows to the displayed SSID & password.
2. Copy the **Windows Explorer Path** (`\\<ip>@<port>\DavWWWRoot\`) and press `Win + R` to open it, **or** open *This PC → Add a network location* and enter `http://<ip>:<port>/`.
3. Sign in with the displayed **Username** (`share-xxxx`) and **Session Password**.

> **50 MB WebClient Limit:** Built-in Windows File Explorer WebClient limits individual downloads to ~50 MB by default unless `HKLM\SYSTEM\CurrentControlSet\Services\WebClient\Parameters\FileSizeLimitInBytes` is increased (up to `4294967295` / ~4 GB max on WebClient). For **1 GB – 100 GB** files with zero registry changes, use **Option B (Browser Fallback)**.

### Option B — Browser Fallback (No Size Limit)
Open `http://<ip>:<port>/` in Microsoft Edge or Google Chrome, sign in with the session credentials, and click any file to download directly with byte-range resume support.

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
| Rust WebDAV `OPTIONS` / `PROPFIND` / Digest / Basic / `Range` / `403` read-only / public-IP block | Verified (`cargo test -p android_server`) | Loopback unit test only | Passed |
| Android APK compile & link (`libandroid_server.so` + Compose UI) | Verified via GitHub Actions | N/A | See release build |
| Android `LocalOnlyHotspot` → Windows 10 File Explorer | **Needs physical hardware** | Not measured | — |
| Android `LocalOnlyHotspot` → Windows 11 File Explorer | **Needs physical hardware** | Not measured | — |
| Existing Wi-Fi → Windows 10/11 (File Explorer & Edge/Chrome) | **Needs physical hardware** | Not measured | — |
| Large files (1 GB – 100 GB, browser fallback & byte-range resume) | **Needs physical hardware** | Not measured | — |
| Multiple simultaneous downloads | **Needs physical hardware** | Not measured | — |
| Interrupted transfer / Wi-Fi disconnect / invalid credentials | **Needs physical hardware** | Not measured | — |
| Screen-off transfer stability (`WakeLock` + `WifiLock`) | **Needs physical hardware** | Not measured | — |
