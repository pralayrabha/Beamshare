(() => {
  "use strict";

  const ROLE = document.querySelector('meta[name="beamdrop-role"]')?.content || "remote";
  const IS_HOST = ROLE === "host";
  const SMALL_FILE_HASH_LIMIT = 32 * 1024 * 1024;

  let sessionToken = sessionStorage.getItem("beamdrop_token") || "";
  let hostStatus = null;
  let pairedSessions = [];
  let info = null;
  let eventSource = null;
  let sseConnected = false;
  let sseRetryTimer = null;
  let syncTimer = null;
  let lastSharedItems = [];
  let selectedQueue = []; // [{ file: File, relPath: string }]
  const activeUploadControllers = new Map();
  let currentLiveCtrl = null;
  let currentLiveTid = null;
  let pendingAlerts = [];
  let toastTimer = null;
  let currentDigest = "";
  let lastQrKey = "";
  let currentMode = IS_HOST ? "connect" : "send";

  const $ = (id) => document.getElementById(id);

  // ---------- Utility ----------

  function formatBytes(bytes) {
    if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
    const units = ["B", "KB", "MB", "GB", "TB"];
    let i = 0;
    let n = bytes;
    while (n >= 1024 && i < units.length - 1) {
      n /= 1024;
      i++;
    }
    return `${n.toFixed(i === 0 ? 0 : n >= 100 ? 0 : 1)} ${units[i]}`;
  }

  function formatSpeed(bps) {
    if (!Number.isFinite(bps) || bps <= 0) return "0 KB/s";
    return `${formatBytes(bps)}/s`;
  }

  function formatEta(remBytes, bps) {
    if (!Number.isFinite(bps) || bps <= 1024 || remBytes <= 0) return "";
    const secs = Math.ceil(remBytes / bps);
    if (secs < 60) return `${secs}s left`;
    const m = Math.floor(secs / 60);
    const s = secs % 60;
    return `${m}m ${s}s left`;
  }

  function showToast(msg) {
    const el = $("toast");
    el.textContent = msg;
    el.classList.remove("hidden");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.add("hidden"), 3000);
  }

  function sleep(ms) {
    return new Promise((r) => setTimeout(r, ms));
  }

  function authHeaders(extra = {}) {
    const h = { ...extra };
    if (!IS_HOST && sessionToken) {
      h["Authorization"] = `Bearer ${sessionToken}`;
    }
    return h;
  }

  function isHostConnected() {
    return IS_HOST && (hostStatus?.paired_device_count || 0) > 0;
  }

  async function apiFetch(path, opts = {}) {
    const res = await fetch(path, {
      ...opts,
      headers: authHeaders(opts.headers || {}),
      credentials: "same-origin",
      cache: "no-store",
    });
    if (res.status === 401 && !IS_HOST && !path.startsWith("/api/pairing/verify")) {
      sessionToken = "";
      sessionStorage.removeItem("beamdrop_token");
      showGate();
      throw new Error("Session expired. Enter the 6-digit PIN again.");
    }
    return res;
  }

  // ---------- Pure-JS Streaming FIPS 180-4 SHA-256 ----------

  const SHA256_K = new Uint32Array([
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
  ]);

  function rotr(x, n) {
    return (x >>> n) | (x << (32 - n));
  }

  class Sha256Hasher {
    constructor() {
      this.h = new Uint32Array([
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
      ]);
      this.buf = new Uint8Array(64);
      this.bufLen = 0;
      this.totalLen = 0n;
      this.w = new Uint32Array(64);
    }

    update(bytes) {
      let off = 0;
      this.totalLen += BigInt(bytes.length);
      if (this.bufLen > 0) {
        const take = Math.min(64 - this.bufLen, bytes.length);
        this.buf.set(bytes.subarray(0, take), this.bufLen);
        this.bufLen += take;
        off += take;
        if (this.bufLen === 64) {
          this._compress(this.buf, 0);
          this.bufLen = 0;
        }
      }
      while (off + 64 <= bytes.length) {
        this._compress(bytes, off);
        off += 64;
      }
      if (off < bytes.length) {
        this.buf.set(bytes.subarray(off), 0);
        this.bufLen = bytes.length - off;
      }
    }

    _compress(block, offset) {
      const w = this.w;
      for (let i = 0; i < 16; i++) {
        const j = offset + i * 4;
        w[i] = ((block[j] << 24) | (block[j + 1] << 16) | (block[j + 2] << 8) | block[j + 3]) >>> 0;
      }
      for (let i = 16; i < 64; i++) {
        const s0 = (rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >>> 3)) >>> 0;
        const s1 = (rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >>> 10)) >>> 0;
        w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
      }
      let [a, b, c, d, e, f, g, h] = this.h;
      for (let i = 0; i < 64; i++) {
        const S1 = (rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)) >>> 0;
        const ch = ((e & f) ^ ((~e >>> 0) & g)) >>> 0;
        const temp1 = (h + S1 + ch + SHA256_K[i] + w[i]) >>> 0;
        const S0 = (rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)) >>> 0;
        const maj = ((a & b) ^ (a & c) ^ (b & c)) >>> 0;
        const temp2 = (S0 + maj) >>> 0;
        h = g; g = f; f = e; e = (d + temp1) >>> 0;
        d = c; c = b; b = a; a = (temp1 + temp2) >>> 0;
      }
      this.h[0] = (this.h[0] + a) >>> 0;
      this.h[1] = (this.h[1] + b) >>> 0;
      this.h[2] = (this.h[2] + c) >>> 0;
      this.h[3] = (this.h[3] + d) >>> 0;
      this.h[4] = (this.h[4] + e) >>> 0;
      this.h[5] = (this.h[5] + f) >>> 0;
      this.h[6] = (this.h[6] + g) >>> 0;
      this.h[7] = (this.h[7] + h) >>> 0;
    }

    digestHex() {
      const bitLen = this.totalLen * 8n;
      const padLen = (((55 - this.bufLen) % 64) + 64) % 64 + 1;
      const finalBuf = new Uint8Array(this.bufLen + padLen + 8);
      finalBuf.set(this.buf.subarray(0, this.bufLen), 0);
      finalBuf[this.bufLen] = 0x80;
      const view = new DataView(finalBuf.buffer);
      view.setUint32(finalBuf.length - 8, Number((bitLen >> 32n) & 0xffffffffn), false);
      view.setUint32(finalBuf.length - 4, Number(bitLen & 0xffffffffn), false);
      for (let off = 0; off < finalBuf.length; off += 64) {
        this._compress(finalBuf, off);
      }
      return Array.from(this.h).map((x) => x.toString(16).padStart(8, "0")).join("");
    }
  }

  async function hashChunkIfFast(u8, totalFileSize) {
    if (window.crypto?.subtle) {
      const digest = await window.crypto.subtle.digest("SHA-256", u8);
      return Array.from(new Uint8Array(digest)).map((b) => b.toString(16).padStart(2, "0")).join("");
    }
    if (totalFileSize <= SMALL_FILE_HASH_LIMIT) {
      const h = new Sha256Hasher();
      h.update(u8);
      return h.digestHex();
    }
    return "";
  }

  // ---------- Boot & Pairing ----------

  async function init() {
    bindUI();

    try {
      const infoRes = await fetch("/api/info", { cache: "no-store" });
      info = await infoRes.json();
      $("header-device-label").textContent = `${info.device_name} · ${info.platform}`;
      $("gate-target-name").textContent = `Connect to ${info.device_name}`;
    } catch {
      $("header-device-label").textContent = "Offline node";
    }

    if (IS_HOST) {
      await showWorkspace();
      return;
    }

    const params = new URLSearchParams(window.location.search);
    const qrToken = params.get("pair");
    if (qrToken) {
      window.history.replaceState({}, document.title, window.location.pathname);
      try {
        await verifyPairing({ qr_token: qrToken, client_name: guessClientName() });
        showToast("Connected via QR code");
        await showWorkspace();
        return;
      } catch (err) {
        showGate(err.message);
        return;
      }
    }

    try {
      const stRes = await fetch("/api/pairing/status", { headers: authHeaders(), credentials: "same-origin" });
      const st = await stRes.json();
      if (st.authenticated) {
        await showWorkspace();
        return;
      }
    } catch {
      // Fall through to PIN gate.
    }

    showGate();
  }

  function guessClientName() {
    const ua = navigator.userAgent || "";
    if (/Android/i.test(ua)) return "Android Browser";
    if (/iPhone|iPad/i.test(ua)) return "iPhone/iPad Browser";
    if (/Windows/i.test(ua)) return "Windows Browser";
    return "Web Browser";
  }

  function showGate(errMsg = "") {
    stopLiveSync();
    $("workspace").classList.add("hidden");
    $("pairing-gate").classList.remove("hidden");
    $("btn-open-settings").classList.add("hidden");
    $("network-suggestion").classList.add("hidden");
    if (errMsg) {
      const e = $("pin-error");
      e.textContent = errMsg;
      e.classList.remove("hidden");
    }
    const first = document.querySelector(".pin-digit[data-idx='0']");
    if (first) first.focus();
  }

  async function showWorkspace() {
    $("pairing-gate").classList.add("hidden");
    $("workspace").classList.remove("hidden");

    if (IS_HOST) {
      $("mode-btn-connect").classList.remove("hidden");
      $("mode-nav").classList.remove("remote-nav");
      $("btn-open-settings").classList.remove("hidden");
      $("host-outbox-card").classList.remove("hidden");
      $("remote-shared-card").classList.add("hidden");
      $("advanced-share-details").classList.remove("hidden");
      $("send-heading").textContent = "Send Files & Folders";
      $("send-subtitle").textContent = "Files appear live in the connected device’s Receive tab with download tracking.";
      $("transfers-heading").textContent = "Incoming & Recent Transfers";
      await refreshHostState();
      // Always start on Connect when nobody is connected yet so pairing is unmistakable!
      switchMode(isHostConnected() ? "send" : "connect");
    } else {
      $("mode-btn-connect").classList.add("hidden");
      $("mode-nav").classList.add("remote-nav");
      $("btn-open-settings").classList.add("hidden");
      $("host-outbox-card").classList.add("hidden");
      $("remote-shared-card").classList.remove("hidden");
      $("advanced-share-details").classList.add("hidden");
      $("send-connect-guard").classList.add("hidden");
      $("receive-connect-guard").classList.add("hidden");
      $("btn-stage-anyway").classList.add("hidden");
      $("send-heading").textContent = `Send to ${info?.device_name || "Host"}`;
      $("send-subtitle").textContent = "Uploads straight into the host’s Receive folder with live progress and resume.";
      $("transfers-heading").textContent = "My Transfers";
      updateRemoteConnectionBar();
      if (info?.primary_ip) {
        $("network-chip-text").textContent = `${info.primary_ip}:${info.http_port}`;
      }
      $("network-suggestion").classList.add("hidden");
      switchMode("send");
    }

    await refreshAllData();
    connectSSE();
    startLiveSyncTimer();
  }

  function updateRemoteConnectionBar() {
    const bar = $("connection-bar");
    bar.classList.add("connected");
    bar.classList.remove("disconnected");
    $("conn-title").textContent = `Connected to ${info?.device_name || "Host"}`;
    $("conn-sub").textContent = "Ready to send or receive files offline.";
    $("btn-conn-action").classList.add("hidden");
  }

  function switchMode(mode) {
    currentMode = mode;
    document.querySelectorAll(".mode-btn").forEach((b) => {
      const active = b.dataset.mode === mode;
      b.classList.toggle("active", active);
      b.setAttribute("aria-selected", String(active));
    });
    document.querySelectorAll(".mode-pane").forEach((pane) => {
      const active = pane.id === `pane-${mode}`;
      pane.classList.toggle("hidden", !active);
      pane.classList.toggle("active", active);
    });
  }

  async function verifyPairing(payload) {
    const res = await fetch("/api/pairing/verify", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      credentials: "same-origin",
      body: JSON.stringify(payload),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      throw new Error(data.error || "Pairing failed");
    }
    sessionToken = data.token || "";
    if (sessionToken) {
      sessionStorage.setItem("beamdrop_token", sessionToken);
    }
    return data;
  }

  // ---------- Host State, Connection UX & Smart Wi-Fi Suggestion ----------

  async function refreshHostState() {
    if (!IS_HOST) return;
    const prevCount = hostStatus?.paired_device_count || 0;
    const res = await apiFetch("/api/host/state");
    if (!res.ok) return;
    const data = await res.json();
    hostStatus = data.status;
    pairedSessions = data.paired_sessions || [];

    const count = hostStatus.paired_device_count || 0;
    const connected = count > 0;

    $("header-device-label").textContent = `${hostStatus.device_name} · ${hostStatus.platform}`;
    $("connect-url-text").textContent = hostStatus.connect_url;
    $("host-pin-value").textContent = `${hostStatus.pin.slice(0, 3)} – ${hostStatus.pin.slice(3)}`;
    $("paired-count-label").textContent = `${count} paired`;
    $("pin-rotate-tag").textContent = hostStatus.auto_rotate_pin ? "Auto-rotates" : "Static until rotated";
    $("receive-dir-hint").textContent = `Saves to ${hostStatus.receive_dir}`;

    // Persistent Connection Bar
    const bar = $("connection-bar");
    bar.classList.toggle("connected", connected);
    bar.classList.toggle("disconnected", !connected);
    const connBtn = $("btn-conn-action");
    connBtn.classList.remove("hidden");
    if (connected) {
      const first = pairedSessions[0];
      $("conn-title").textContent = count === 1 && first
        ? `Connected to ${first.client_name}`
        : `Connected · ${count} devices paired`;
      $("conn-sub").textContent = count === 1 && first
        ? `${first.client_ip} · Ready to send & receive`
        : "Ready to send & receive offline";
      connBtn.textContent = "Add / QR";
      connBtn.className = "btn btn-outline btn-sm";
    } else {
      $("conn-title").textContent = "Not connected to any device";
      $("conn-sub").textContent = "Scan the QR code or enter the PIN on your other device first.";
      connBtn.textContent = "Connect Device";
      connBtn.className = "btn btn-primary btn-sm";
    }

    // Connected Ready Card inside Connect tab
    $("connected-ready-card").classList.toggle("hidden", !connected);
    if (connected) {
      const first = pairedSessions[0];
      $("connected-ready-title").textContent = count === 1 && first
        ? `Connected to ${first.client_name}`
        : `${count} devices connected`;
      $("connected-ready-sub").textContent = "You can now send files directly or wait to receive incoming files.";
      const sessList = $("paired-sessions-list");
      sessList.textContent = "";
      pairedSessions.forEach((s) => {
        const row = document.createElement("div");
        row.className = "list-row";
        const m = document.createElement("div");
        m.className = "row-main";
        const t = document.createElement("div");
        t.className = "row-title";
        t.textContent = s.client_name;
        const sub = document.createElement("div");
        sub.className = "row-sub";
        sub.textContent = `${s.client_ip} · paired via ${s.paired_via.toUpperCase()}`;
        m.append(t, sub);
        const pill = document.createElement("span");
        pill.className = "status-pill completed";
        pill.textContent = "Connected";
        row.append(m, pill);
        sessList.appendChild(row);
      });
      updateQueuedReadyNote();
    }

    // Toast when a new device connects live!
    if (count > prevCount && prevCount === 0) {
      const name = pairedSessions[0]?.client_name || "Device";
      showToast(`${name} connected! Ready to send & receive.`);
    }

    // Smart Send & Receive guards
    $("send-connect-guard").classList.toggle("hidden", connected);
    $("receive-connect-guard").classList.toggle("hidden", connected);
    updateSendButtonLabels();

    // Wi-Fi / Hotspot detection banner
    const isWindows = hostStatus.platform === "windows";
    const isAndroid = hostStatus.platform === "android";
    const netOk = !!hostStatus.has_wifi_or_hotspot;

    if (netOk && hostStatus.primary_ip) {
      const topIf = hostStatus.interfaces?.[0];
      $("network-chip-text").textContent = topIf
        ? `${topIf.ip} · ${topIf.label}`
        : hostStatus.primary_ip;
      $("network-dot").classList.remove("offline");
      $("network-suggestion").classList.add("hidden");
    } else {
      $("network-dot").classList.add("offline");
      $("network-chip-text").textContent = isWindows ? "Wi-Fi off" : "Hotspot / Wi-Fi off";
      if (isWindows) {
        $("suggestion-title").textContent = "Turn on Wi-Fi on Windows";
        $("suggestion-desc").textContent = "Connect this PC to your phone’s hotspot or local Wi-Fi (no internet needed). Hides automatically once Wi-Fi connects.";
      } else if (isAndroid) {
        $("suggestion-title").textContent = "Turn on Mobile Hotspot or Wi-Fi";
        $("suggestion-desc").textContent = "Tap Start Offline Hotspot above (mobile data can stay OFF) so Windows can connect directly.";
      } else {
        $("suggestion-title").textContent = "Connect to a local Wi-Fi or hotspot";
        $("suggestion-desc").textContent = "No active local network interface detected yet.";
      }
      $("network-suggestion").classList.remove("hidden");
    }

    // Platform-specific steps
    const stepsEl = $("guide-steps");
    stepsEl.textContent = "";
    const steps = isWindows
      ? [
          "Turn on Wi-Fi on this Windows PC and connect to your phone’s hotspot (mobile data can stay OFF).",
          "Scan the QR code on the left with your phone’s camera — or type the URL and 6-digit PIN.",
          "Once this screen turns green (“Connected”), tap Send or Receive.",
        ]
      : [
          "Turn on Mobile Hotspot on Android (mobile data can stay OFF) and connect your Windows PC to it.",
          "Open the URL on the left in Chrome/Edge on Windows and enter the 6-digit PIN.",
          "Once this screen turns green (“Connected”), tap Send or Receive.",
        ];
    steps.forEach((txt) => {
      const li = document.createElement("li");
      li.textContent = txt;
      stepsEl.appendChild(li);
    });

    // Interfaces
    const ifContainer = $("iface-list");
    ifContainer.textContent = "";
    (hostStatus.interfaces || []).slice(0, 3).forEach((iface) => {
      const row = document.createElement("div");
      row.className = "iface-row";
      const lbl = document.createElement("span");
      lbl.textContent = `${iface.label} (${iface.name})`;
      const ip = document.createElement("strong");
      ip.textContent = iface.ip;
      row.append(lbl, ip);
      ifContainer.appendChild(row);
    });

    if ($("settings-modal").classList.contains("hidden")) {
      $("setting-device-name").value = hostStatus.device_name;
      $("setting-receive-dir").value = hostStatus.receive_dir;
      $("setting-manual-approval").checked = !!hostStatus.require_manual_approval;
      $("setting-auto-rotate").checked = !!hostStatus.auto_rotate_pin;
    }

    const qrKey = `${hostStatus.pair_url}|${hostStatus.pin}`;
    if (qrKey !== lastQrKey) {
      const qrRes = await apiFetch("/api/qr");
      if (qrRes.ok) {
        const svg = await qrRes.text();
        $("qr-image").src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
        $("qr-image").classList.remove("hidden");
        $("qr-placeholder").classList.add("hidden");
        lastQrKey = qrKey;
      }
    }
  }

  function updateQueuedReadyNote() {
    const note = $("queued-ready-note");
    if (selectedQueue.length > 0) {
      note.textContent = `${selectedQueue.length} file${selectedQueue.length === 1 ? "" : "s"} queued in Send — tap Send Files to transfer now!`;
      note.classList.remove("hidden");
    } else {
      note.classList.add("hidden");
    }
  }

  function updateSendButtonLabels() {
    const btn = $("btn-start-upload");
    const stageBtn = $("btn-stage-anyway");
    if (!IS_HOST) {
      btn.textContent = "Send Now";
      stageBtn.classList.add("hidden");
      return;
    }
    if (isHostConnected()) {
      const n = hostStatus.paired_device_count;
      btn.textContent = n === 1 ? "Send to Connected Device" : `Send to ${n} Devices`;
      stageBtn.classList.add("hidden");
    } else {
      btn.textContent = "Connect to Send";
      stageBtn.classList.remove("hidden");
    }
  }

  // ---------- Live SSE + Auto-Reconnect + Polling Fallback ----------

  function setLivePill(online) {
    const pill = $("live-pill");
    pill.textContent = online ? "Live" : "Syncing";
    pill.classList.toggle("syncing", !online);
  }

  function connectSSE() {
    if (eventSource) {
      eventSource.close();
      eventSource = null;
    }
    clearTimeout(sseRetryTimer);
    try {
      eventSource = new EventSource("/api/events");
      eventSource.onopen = () => {
        sseConnected = true;
        setLivePill(true);
      };
      eventSource.onmessage = (evt) => {
        sseConnected = true;
        setLivePill(true);
        try {
          const msg = JSON.parse(evt.data);
          if (msg.type === "transfer_updated") {
            refreshTransfers();
          } else if (msg.type === "peers_updated") {
            refreshPeers();
          } else if (msg.type === "shared_updated") {
            refreshShared();
          } else if (msg.type === "pairing_updated" && IS_HOST) {
            refreshHostState();
          } else if (msg.type === "pin_alert" && IS_HOST) {
            pushSecurityAlert(msg.message);
          } else if (msg.type === "connected") {
            refreshAllData();
          }
        } catch {
          // Ignore keepalive comments.
        }
      };
      eventSource.onerror = () => {
        sseConnected = false;
        setLivePill(false);
        if (eventSource) {
          eventSource.close();
          eventSource = null;
        }
        sseRetryTimer = setTimeout(connectSSE, 2500);
      };
    } catch {
      sseConnected = false;
      setLivePill(false);
    }
  }

  function startLiveSyncTimer() {
    clearInterval(syncTimer);
    syncTimer = setInterval(() => {
      if (document.visibilityState === "hidden") return;
      refreshAllData();
      if (IS_HOST) refreshHostState().catch(() => {});
    }, 2000);
  }

  function stopLiveSync() {
    clearInterval(syncTimer);
    clearTimeout(sseRetryTimer);
    if (eventSource) {
      eventSource.close();
      eventSource = null;
    }
  }

  async function refreshAllData() {
    await Promise.allSettled([refreshTransfers(), refreshShared(), refreshPeers()]);
  }

  function pushSecurityAlert(text) {
    pendingAlerts.unshift({ text, id: Date.now() });
    pendingAlerts = pendingAlerts.slice(0, 3);
    renderAlerts([]);
  }

  function renderAlerts(pendingTransfers) {
    const stack = $("alert-stack");
    stack.textContent = "";

    pendingTransfers.forEach((tr) => {
      const banner = document.createElement("div");
      banner.className = "alert-banner";
      const msg = document.createElement("div");
      const strong = document.createElement("strong");
      strong.textContent = `${tr.peer_name} (${tr.peer_ip})`;
      msg.append(strong, document.createTextNode(` wants to send ${tr.files.length} file(s) (${formatBytes(tr.total_bytes)}).`));

      const actions = document.createElement("div");
      actions.className = "alert-actions";
      const btnApprove = document.createElement("button");
      btnApprove.className = "btn btn-success btn-sm";
      btnApprove.textContent = "Approve";
      btnApprove.onclick = async () => {
        await apiFetch(`/api/transfers/${tr.transfer_id}/approve`, { method: "POST" });
        refreshTransfers();
      };
      const btnReject = document.createElement("button");
      btnReject.className = "btn btn-danger btn-sm";
      btnReject.textContent = "Reject";
      btnReject.onclick = async () => {
        await apiFetch(`/api/transfers/${tr.transfer_id}/reject`, { method: "POST" });
        refreshTransfers();
      };
      actions.append(btnApprove, btnReject);
      banner.append(msg, actions);
      stack.appendChild(banner);
    });

    pendingAlerts.forEach((al) => {
      const banner = document.createElement("div");
      banner.className = "alert-banner danger";
      const txt = document.createElement("div");
      txt.textContent = al.text;
      const dismiss = document.createElement("button");
      dismiss.className = "btn btn-ghost btn-sm";
      dismiss.textContent = "Dismiss";
      dismiss.onclick = () => {
        pendingAlerts = pendingAlerts.filter((x) => x.id !== al.id);
        renderAlerts(pendingTransfers);
      };
      banner.append(txt, dismiss);
      stack.appendChild(banner);
    });
  }

  // ---------- Transfers Rendering ----------

  async function refreshTransfers() {
    const res = await apiFetch("/api/transfers");
    if (!res.ok) return;
    const data = await res.json();
    const list = data.transfers || [];

    if (IS_HOST) {
      const waiting = list.filter((t) => t.status === "pending_approval");
      renderAlerts(waiting);
      const badgeCount = list.filter((t) => t.direction === "incoming" && (t.status === "active" || t.status === "pending_approval")).length;
      updateReceiveBadge(badgeCount);
    }

    const container = $("transfers-list");
    container.textContent = "";
    if (list.length === 0) {
      const empty = document.createElement("div");
      empty.className = "empty-state";
      const p = document.createElement("p");
      p.textContent = "Waiting for transfers";
      const sp = document.createElement("span");
      sp.textContent = "Incoming and completed transfers will appear here live with SHA-256 checksums.";
      empty.append(p, sp);
      container.appendChild(empty);
      return;
    }

    list.forEach((tr) => {
      const card = document.createElement("div");
      card.className = "transfer-card";

      const top = document.createElement("div");
      top.className = "transfer-top";

      const left = document.createElement("div");
      const title = document.createElement("div");
      title.className = "transfer-title";
      const dirLabel = tr.purpose === "share"
        ? "Sent to connected outbox"
        : tr.direction === "outgoing"
          ? `Sent to ${tr.peer_name}`
          : `Received from ${tr.peer_name}`;
      title.textContent = `${dirLabel} · ${tr.files.length} file${tr.files.length === 1 ? "" : "s"}`;

      const pct = tr.total_bytes > 0 ? Math.min(100, Math.round((tr.bytes_transferred / tr.total_bytes) * 100)) : 100;
      const meta = document.createElement("div");
      meta.className = "transfer-meta";
      const parts = [`${formatBytes(tr.bytes_transferred)} / ${formatBytes(tr.total_bytes)} (${pct}%)`];
      if (tr.status === "active" && tr.speed_bps > 0) {
        parts.push(formatSpeed(tr.speed_bps));
        const eta = formatEta(tr.total_bytes - tr.bytes_transferred, tr.speed_bps);
        if (eta) parts.push(eta);
      }
      if (tr.resumed_bytes > 0) parts.push(`Resumed ${formatBytes(tr.resumed_bytes)}`);
      if (tr.transport === "e2e-x25519-chacha20poly1305") parts.push("E2E Encrypted");
      meta.textContent = parts.join(" · ");
      left.append(title, meta);

      const pill = document.createElement("span");
      pill.className = `status-pill ${tr.status}`;
      pill.textContent = tr.status.replace("_", " ");
      top.append(left, pill);

      const track = document.createElement("div");
      track.className = "progress-track";
      const fill = document.createElement("div");
      fill.className = `progress-fill ${tr.status}`;
      fill.style.width = `${pct}%`;
      track.appendChild(fill);

      const filesWrap = document.createElement("div");
      filesWrap.className = "transfer-files";
      tr.files.slice(0, 8).forEach((f) => {
        const frow = document.createElement("div");
        frow.className = "transfer-file-row";
        const fname = document.createElement("span");
        fname.className = "transfer-file-name";
        fname.textContent = f.saved_path || f.rel_path;
        frow.appendChild(fname);

        if (f.verified_sha256) {
          const btnDigest = document.createElement("button");
          btnDigest.type = "button";
          btnDigest.className = "digest-btn";
          btnDigest.textContent = f.sha256_verified ? "SHA-256 Verified" : "SHA-256";
          btnDigest.onclick = () => openDigestModal(f.saved_path || f.rel_path, f.verified_sha256, f.sha256_verified);
          frow.appendChild(btnDigest);
        } else if (f.status === "failed" && f.error) {
          const errTag = document.createElement("span");
          errTag.className = "meta-text";
          errTag.style.color = "var(--danger)";
          errTag.textContent = "Error";
          errTag.title = f.error;
          frow.appendChild(errTag);
        } else {
          const sz = document.createElement("span");
          sz.className = "meta-text";
          sz.textContent = formatBytes(f.size);
          frow.appendChild(sz);
        }
        filesWrap.appendChild(frow);
      });
      if (tr.files.length > 8) {
        const more = document.createElement("div");
        more.className = "meta-text";
        more.textContent = `+ ${tr.files.length - 8} more file(s)`;
        filesWrap.appendChild(more);
      }

      card.append(top, track, filesWrap);

      if (tr.error) {
        const errLine = document.createElement("div");
        errLine.className = "form-error";
        errLine.style.marginTop = "8px";
        errLine.textContent = tr.error;
        card.appendChild(errLine);
      }

      if (tr.status === "active" || tr.status === "paused") {
        const acts = document.createElement("div");
        acts.className = "transfer-actions";
        if (tr.status === "active") {
          const bp = document.createElement("button");
          bp.className = "btn btn-outline btn-sm";
          bp.textContent = "Pause";
          bp.onclick = async () => {
            const ctrl = activeUploadControllers.get(tr.transfer_id);
            if (ctrl) ctrl.paused = true;
            await apiFetch(`/api/transfers/${tr.transfer_id}/pause`, { method: "POST" });
            refreshTransfers();
          };
          acts.appendChild(bp);
        } else {
          const br = document.createElement("button");
          br.className = "btn btn-primary btn-sm";
          br.textContent = "Resume";
          br.onclick = async () => {
            const ctrl = activeUploadControllers.get(tr.transfer_id);
            if (ctrl) ctrl.paused = false;
            await apiFetch(`/api/transfers/${tr.transfer_id}/resume`, { method: "POST" });
            refreshTransfers();
          };
          acts.appendChild(br);
        }
        const bc = document.createElement("button");
        bc.className = "btn btn-danger btn-sm";
        bc.textContent = "Cancel";
        bc.onclick = async () => {
          const ctrl = activeUploadControllers.get(tr.transfer_id);
          if (ctrl) ctrl.cancelled = true;
          await apiFetch(`/api/transfers/${tr.transfer_id}/cancel`, { method: "POST" });
          refreshTransfers();
        };
        acts.appendChild(bc);
        card.appendChild(acts);
      }

      container.appendChild(card);
    });
  }

  function updateReceiveBadge(count) {
    const el = $("receive-badge");
    if (count > 0) {
      el.textContent = String(count);
      el.classList.remove("hidden");
    } else {
      el.classList.add("hidden");
    }
  }

  // ---------- Streaming Chunked Upload ----------

  function addFilesToQueue(items) {
    for (const item of items) {
      const exists = selectedQueue.some(
        (q) => q.relPath === item.relPath && q.file.size === item.file.size && q.file.lastModified === item.file.lastModified
      );
      if (!exists) selectedQueue.push(item);
    }
    renderQueue();
  }

  function renderQueue() {
    const box = $("queue-box");
    const list = $("queue-list");
    const sendBadge = $("send-badge");

    if (selectedQueue.length === 0) {
      box.classList.add("hidden");
      list.textContent = "";
      sendBadge.classList.add("hidden");
      updateQueuedReadyNote();
      return;
    }

    box.classList.remove("hidden");
    sendBadge.textContent = String(selectedQueue.length);
    sendBadge.classList.remove("hidden");

    const total = selectedQueue.reduce((acc, q) => acc + q.file.size, 0);
    $("queue-summary").textContent = `${selectedQueue.length} file${selectedQueue.length === 1 ? "" : "s"} · ${formatBytes(total)}`;
    list.textContent = "";
    selectedQueue.slice(0, 40).forEach((item) => {
      const li = document.createElement("li");
      li.className = "queue-item";
      const p = document.createElement("span");
      p.className = "queue-path";
      p.textContent = item.relPath;
      const sz = document.createElement("span");
      sz.className = "meta-text";
      sz.textContent = formatBytes(item.file.size);
      li.append(p, sz);
      list.appendChild(li);
    });
    updateSendButtonLabels();
    updateQueuedReadyNote();
  }

  function updateLiveUploadUI(name, doneBytes, totalBytes, speedBps, detail, paused) {
    $("live-upload-box").classList.remove("hidden");
    const pct = totalBytes > 0 ? Math.min(100, Math.round((doneBytes / totalBytes) * 100)) : 100;
    $("live-upload-name").textContent = name;
    $("live-upload-stats").textContent = `${pct}% · ${formatSpeed(speedBps)}`;
    $("live-upload-fill").style.width = `${pct}%`;
    const eta = formatEta(totalBytes - doneBytes, speedBps);
    $("live-upload-detail").textContent = detail || `${formatBytes(doneBytes)} / ${formatBytes(totalBytes)}${eta ? " · " + eta : ""}`;
    $("btn-live-pause").textContent = paused ? "Resume" : "Pause";
  }

  async function runChunkedUpload(allowUnconnectedStage = false) {
    if (selectedQueue.length === 0) return;

    // Smart guard: NEVER pretend to transfer to nobody!
    if (IS_HOST && !isHostConnected() && !allowUnconnectedStage) {
      showToast("Connect a device first — your files stay queued in Send!");
      switchMode("connect");
      return;
    }

    const btn = $("btn-start-upload");
    btn.disabled = true;
    btn.textContent = "Starting…";

    const items = selectedQueue.slice();
    const totalAllBytes = items.reduce((acc, q) => acc + q.file.size, 0);
    const maxFileSize = items.reduce((acc, q) => Math.max(acc, q.file.size), 0);
    const desiredChunkSize = maxFileSize > 20 * 1024 * 1024 ? 2 * 1024 * 1024 : 1024 * 1024;

    try {
      const manifest = items.map((item, i) => ({
        id: `u${i}`,
        rel_path: item.relPath,
        size: item.file.size,
        last_modified: item.file.lastModified || 0,
        expected_sha256: null,
      }));

      const purpose = IS_HOST ? "share" : "receive";
      const initRes = await apiFetch("/api/transfers/init", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          chunk_size: desiredChunkSize,
          purpose,
          files: manifest,
        }),
      });
      const initData = await initRes.json();
      if (!initRes.ok) {
        throw new Error(initData.error || "Failed to initialize transfer");
      }

      const tid = initData.transfer_id;
      const ctrl = { paused: false, cancelled: false };
      currentLiveCtrl = ctrl;
      currentLiveTid = tid;
      activeUploadControllers.set(tid, ctrl);
      selectedQueue = [];
      renderQueue();
      updateLiveUploadUI(items[0].relPath, 0, totalAllBytes, 0, "Starting upload…", false);
      await refreshTransfers();

      if (initData.status === "pending_approval") {
        updateLiveUploadUI(items[0].relPath, 0, totalAllBytes, 0, "Waiting for receiver approval…", false);
        showToast("Waiting for receiver approval…");
        await waitUntilApproved(tid, ctrl);
      }

      const chunkSize = initData.chunk_size;
      const startTime = performance.now();
      let totalDone = 0;
      let resumedBytes = 0;
      let resumedCount = 0;

      for (let i = 0; i < items.length; i++) {
        const fMeta = initData.files[i];
        const fileObj = items[i].file;
        const already = new Set(fMeta.received_chunks || []);
        if (already.size > 0) resumedCount++;

        const canFullHashInline = fileObj.size <= SMALL_FILE_HASH_LIMIT && already.size === 0;
        const fileHasher = canFullHashInline ? new Sha256Hasher() : null;

        for (let idx = 0; idx < fMeta.total_chunks; idx++) {
          if (ctrl.cancelled) throw new Error("Transfer cancelled");
          while (ctrl.paused) {
            updateLiveUploadUI(fMeta.rel_path, totalDone, totalAllBytes, 0, "Paused", true);
            await sleep(250);
            if (ctrl.cancelled) throw new Error("Transfer cancelled");
          }

          const start = idx * chunkSize;
          const end = Math.min(start + chunkSize, fileObj.size);
          const chunkLen = end - start;

          if (already.has(idx)) {
            resumedBytes += chunkLen;
            totalDone += chunkLen;
            updateLiveUploadUI(fMeta.rel_path, totalDone, totalAllBytes, 0, `Resumed from ${formatBytes(resumedBytes)}`, false);
            continue;
          }

          const chunkBuf = new Uint8Array(await fileObj.slice(start, end).arrayBuffer());
          if (fileHasher) fileHasher.update(chunkBuf);
          const chunkSha = await hashChunkIfFast(chunkBuf, fileObj.size);

          await uploadChunkWithRetry(tid, fMeta.file_id, idx, chunkBuf, chunkSha, ctrl);

          totalDone += chunkLen;
          const elapsedS = Math.max(0.1, (performance.now() - startTime) / 1000);
          const bps = Math.max(0, totalDone - resumedBytes) / elapsedS;
          updateLiveUploadUI(fMeta.rel_path, totalDone, totalAllBytes, bps, "", false);
        }

        updateLiveUploadUI(fMeta.rel_path, totalDone, totalAllBytes, 0, "Finalizing & computing SHA-256 on server…", false);
        const expectedSha = fileHasher ? fileHasher.digestHex() : null;
        const doneRes = await apiFetch(`/api/transfers/${tid}/files/${fMeta.file_id}/complete`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ expected_sha256: expectedSha }),
        });
        const doneData = await doneRes.json().catch(() => ({}));
        if (!doneRes.ok) {
          throw new Error(doneData.error || `Finalization failed for ${fMeta.rel_path}`);
        }
      }

      activeUploadControllers.delete(tid);
      currentLiveCtrl = null;
      currentLiveTid = null;
      $("live-upload-box").classList.add("hidden");

      if (IS_HOST) {
        showToast(
          isHostConnected()
            ? `Ready! ${items.length} file${items.length === 1 ? "" : "s"} pushed to connected device’s Receive tab`
            : `Staged ${items.length} file${items.length === 1 ? "" : "s"} — connect a device so it can download them`
        );
      } else {
        showToast(
          resumedCount > 0
            ? `Sent! Resumed ${resumedCount} file${resumedCount === 1 ? "" : "s"} · SHA-256 done`
            : `Sent ${items.length} file${items.length === 1 ? "" : "s"} · SHA-256 done`
        );
      }
      await refreshAllData();
    } catch (err) {
      $("live-upload-box").classList.add("hidden");
      currentLiveCtrl = null;
      currentLiveTid = null;
      showToast(err.message || "Transfer failed");
      await refreshAllData();
    } finally {
      btn.disabled = false;
      updateSendButtonLabels();
    }
  }

  async function waitUntilApproved(tid, ctrl) {
    while (!ctrl.cancelled) {
      const res = await apiFetch("/api/transfers");
      if (res.ok) {
        const data = await res.json();
        const found = (data.transfers || []).find((t) => t.transfer_id === tid);
        if (!found) throw new Error("Transfer disappeared");
        if (found.status === "active") return;
        if (found.status === "rejected" || found.status === "cancelled") {
          throw new Error(`Transfer ${found.status} by receiver`);
        }
      }
      await sleep(500);
    }
    throw new Error("Transfer cancelled");
  }

  async function uploadChunkWithRetry(tid, fileId, chunkIdx, bytes, chunkSha, ctrl) {
    let attempt = 0;
    while (attempt < 6) {
      if (ctrl.cancelled) throw new Error("Transfer cancelled");
      while (ctrl.paused) {
        await sleep(250);
        if (ctrl.cancelled) throw new Error("Transfer cancelled");
      }
      try {
        const headers = { "Content-Type": "application/octet-stream" };
        if (chunkSha) headers["X-Chunk-SHA256"] = chunkSha;
        const res = await apiFetch(`/api/transfers/${tid}/files/${fileId}/chunks/${chunkIdx}`, {
          method: "PUT",
          headers,
          body: bytes,
        });
        if (res.ok) return;
        if (res.status === 409) {
          const d = await res.json().catch(() => ({}));
          if ((d.error || "").toLowerCase().includes("paused")) {
            ctrl.paused = true;
            await sleep(400);
            continue;
          }
          throw new Error(d.error || "Transfer stopped");
        }
        if (res.status === 400 || res.status === 403 || res.status === 404) {
          const d = await res.json().catch(() => ({}));
          throw new Error(d.error || "Upload rejected");
        }
        attempt++;
      } catch (e) {
        if (String(e.message).includes("cancelled") || String(e.message).includes("stopped")) {
          throw e;
        }
        attempt++;
      }
      await sleep(Math.min(4000, 350 * Math.pow(2, attempt)));
    }
    throw new Error("Connection lost after retries. Re-drop the same files to resume.");
  }

  // ---------- Recursive Folder Drag & Drop ----------

  async function collectDroppedItems(dataTransfer) {
    const out = [];
    const items = Array.from(dataTransfer.items || []);
    const entries = items
      .map((item) => (item.webkitGetAsEntry ? item.webkitGetAsEntry() : null))
      .filter(Boolean);

    if (entries.length === 0) {
      for (const file of Array.from(dataTransfer.files || [])) {
        out.push({ file, relPath: file.webkitRelativePath || file.name });
      }
      return out;
    }

    async function walk(entry, prefix) {
      if (entry.isFile) {
        const file = await new Promise((resolve, reject) => entry.file(resolve, reject));
        out.push({ file, relPath: prefix ? `${prefix}/${file.name}` : file.name });
      } else if (entry.isDirectory) {
        const reader = entry.createReader();
        const nextPrefix = prefix ? `${prefix}/${entry.name}` : entry.name;
        while (true) {
          const batch = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
          if (!batch.length) break;
          for (const child of batch) {
            await walk(child, nextPrefix);
          }
        }
      }
    }

    for (const e of entries) {
      await walk(e, "");
    }
    return out;
  }

  // ---------- Shared / Outbox (Live Send → Receive with Download Status!) ----------

  async function refreshShared() {
    const res = await apiFetch("/api/shared");
    if (!res.ok) return;
    const data = await res.json();
    const items = data.items || [];
    lastSharedItems = items;

    if (IS_HOST) {
      $("outbox-count-label").textContent = `${items.length} file${items.length === 1 ? "" : "s"}`;
      renderSharedList($("outbox-list"), items, true);
    } else {
      updateReceiveBadge(items.length);
      $("btn-download-all").classList.toggle("hidden", items.length < 2);
      renderSharedList($("shared-list"), items, false);
    }
  }

  function renderSharedList(wrap, items, hostOutbox) {
    wrap.textContent = "";
    if (items.length === 0) {
      const empty = document.createElement("div");
      empty.className = "empty-state";
      const p = document.createElement("p");
      p.textContent = hostOutbox ? "No files sent yet" : "No files to receive yet";
      const sp = document.createElement("span");
      sp.textContent = hostOutbox
        ? "Connect a device, then drop files above to send them live."
        : "Files sent from the other device will pop up here live with a Download button.";
      empty.append(p, sp);
      wrap.appendChild(empty);
      return;
    }

    items.forEach((item) => {
      const row = document.createElement("div");
      row.className = "list-row";
      const main = document.createElement("div");
      main.className = "row-main";
      const t = document.createElement("div");
      t.className = "row-title";
      t.textContent = item.rel_path;
      const sub = document.createElement("div");
      sub.className = "row-sub";
      sub.textContent = item.sha256
        ? `${formatBytes(item.size)} · SHA-256 ${item.sha256.slice(0, 12)}…`
        : formatBytes(item.size);
      main.append(t, sub);

      const acts = document.createElement("div");
      acts.className = "row-actions";

      if (hostOutbox) {
        const statusPill = document.createElement("span");
        const dc = item.download_count || 0;
        statusPill.className = `status-pill ${dc > 0 ? "completed" : "waiting"}`;
        statusPill.textContent = dc > 0 ? `Downloaded (${dc}×)` : "Waiting for receiver";
        acts.appendChild(statusPill);
      }

      const dl = document.createElement("a");
      dl.className = hostOutbox ? "btn btn-outline btn-sm" : "btn btn-primary btn-sm";
      dl.textContent = hostOutbox ? "Save Copy" : "Download";
      dl.href = `/api/shared/${item.id}/download`;
      dl.download = item.name;
      acts.appendChild(dl);

      if (hostOutbox) {
        const rm = document.createElement("button");
        rm.type = "button";
        rm.className = "btn btn-ghost btn-sm";
        rm.textContent = "Remove";
        rm.onclick = async () => {
          await apiFetch(`/api/shared/${item.id}`, { method: "DELETE" });
          refreshShared();
        };
        acts.appendChild(rm);
      }

      row.append(main, acts);
      wrap.appendChild(row);
    });
  }

  // ---------- Nearby Devices ----------

  async function refreshPeers() {
    const res = await apiFetch("/api/peers");
    if (!res.ok) return;
    const data = await res.json();
    const peers = data.peers || [];

    const badge = $("devices-badge");
    if (peers.length > 0) {
      badge.textContent = String(peers.length);
      badge.classList.remove("hidden");
    } else {
      badge.classList.add("hidden");
    }

    const wrap = $("peers-list");
    wrap.textContent = "";
    if (peers.length === 0) {
      const empty = document.createElement("div");
      empty.className = "empty-state";
      const p = document.createElement("p");
      p.textContent = "No other BeamDrop devices found yet";
      const sp = document.createElement("span");
      sp.textContent = "Open BeamDrop on another device connected to the same hotspot or Wi-Fi, or probe its IP above.";
      empty.append(p, sp);
      wrap.appendChild(empty);
      return;
    }

    peers.forEach((peer) => {
      const row = document.createElement("div");
      row.className = "list-row";
      const main = document.createElement("div");
      main.className = "row-main";
      const t = document.createElement("div");
      t.className = "row-title";
      t.textContent = `${peer.device_name} (${peer.platform})`;
      const sub = document.createElement("div");
      sub.className = "row-sub";
      sub.textContent = `${peer.ip}:${peer.http_port} · encrypted port ${peer.peer_port} · ${peer.discovered_via}`;
      main.append(t, sub);

      const acts = document.createElement("div");
      acts.className = "row-actions";
      if (IS_HOST) {
        const sendBtn = document.createElement("button");
        sendBtn.type = "button";
        sendBtn.className = "btn btn-primary btn-sm";
        sendBtn.textContent = "Encrypted Send";
        sendBtn.onclick = () => {
          $("peer-send-addr").value = `${peer.ip}:${peer.peer_port}`;
          $("peer-send-error").classList.add("hidden");
          $("peer-send-status").textContent = "";
          $("peer-send-modal").classList.remove("hidden");
        };
        acts.appendChild(sendBtn);
      }
      const openBtn = document.createElement("a");
      openBtn.className = "btn btn-outline btn-sm";
      openBtn.textContent = "Open Web UI";
      openBtn.href = `http://${peer.ip}:${peer.http_port}/`;
      openBtn.target = "_blank";
      openBtn.rel = "noopener";
      acts.appendChild(openBtn);

      row.append(main, acts);
      wrap.appendChild(row);
    });
  }

  // ---------- Modals & Events ----------

  function openDigestModal(name, hex, verified) {
    currentDigest = hex;
    $("digest-file-name").textContent = name;
    $("digest-hex").textContent = hex;
    $("digest-status").textContent = verified ? "Verified end-to-end (client + server match)" : "Computed on server after transfer";
    $("digest-modal").classList.remove("hidden");
  }

  function bindUI() {
    document.querySelectorAll(".mode-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        switchMode(btn.dataset.mode);
        if (btn.dataset.mode === "receive" || btn.dataset.mode === "connect") refreshAllData();
      });
    });

    // Connection shortcut buttons
    $("btn-conn-action").addEventListener("click", () => switchMode("connect"));
    $("btn-guard-connect").addEventListener("click", () => switchMode("connect"));
    $("btn-receive-connect").addEventListener("click", () => switchMode("connect"));
    $("btn-go-send").addEventListener("click", () => switchMode("send"));
    $("btn-go-receive").addEventListener("click", () => switchMode("receive"));
    $("btn-open-devices").addEventListener("click", () => switchMode("devices"));

    // Live upload Pause / Cancel
    $("btn-live-pause").addEventListener("click", async () => {
      if (!currentLiveCtrl || !currentLiveTid) return;
      currentLiveCtrl.paused = !currentLiveCtrl.paused;
      $("btn-live-pause").textContent = currentLiveCtrl.paused ? "Resume" : "Pause";
      await apiFetch(`/api/transfers/${currentLiveTid}/${currentLiveCtrl.paused ? "pause" : "resume"}`, { method: "POST" });
    });
    $("btn-live-cancel").addEventListener("click", async () => {
      if (!currentLiveCtrl || !currentLiveTid) return;
      currentLiveCtrl.cancelled = true;
      await apiFetch(`/api/transfers/${currentLiveTid}/cancel`, { method: "POST" });
    });

    // Download All
    $("btn-download-all").addEventListener("click", async () => {
      for (const item of lastSharedItems) {
        const a = document.createElement("a");
        a.href = `/api/shared/${item.id}/download`;
        a.download = item.name;
        document.body.appendChild(a);
        a.click();
        a.remove();
        await sleep(300);
      }
    });

    // PIN inputs
    const digits = Array.from(document.querySelectorAll(".pin-digit"));
    digits.forEach((input, idx) => {
      input.addEventListener("input", () => {
        input.value = input.value.replace(/\D/g, "").slice(0, 1);
        if (input.value && idx < digits.length - 1) digits[idx + 1].focus();
      });
      input.addEventListener("keydown", (e) => {
        if (e.key === "Backspace" && !input.value && idx > 0) digits[idx - 1].focus();
      });
      input.addEventListener("paste", (e) => {
        const pasted = (e.clipboardData?.getData("text") || "").replace(/\D/g, "").slice(0, 6);
        if (pasted.length > 0) {
          e.preventDefault();
          pasted.split("").forEach((ch, i) => {
            if (digits[i]) digits[i].value = ch;
          });
          digits[Math.min(pasted.length, digits.length - 1)].focus();
        }
      });
    });

    $("pin-form").addEventListener("submit", async (e) => {
      e.preventDefault();
      const pin = digits.map((d) => d.value).join("");
      const errEl = $("pin-error");
      errEl.classList.add("hidden");
      if (pin.length !== 6) {
        errEl.textContent = "Enter all 6 digits.";
        errEl.classList.remove("hidden");
        return;
      }
      const btn = $("btn-verify-pin");
      btn.disabled = true;
      try {
        await verifyPairing({
          pin,
          client_name: $("client-name-input").value.trim() || guessClientName(),
        });
        showToast("Connected successfully");
        await showWorkspace();
      } catch (err) {
        errEl.textContent = err.message;
        errEl.classList.remove("hidden");
        digits.forEach((d) => { d.value = ""; });
        digits[0].focus();
      } finally {
        btn.disabled = false;
      }
    });

    // Host pair actions
    $("btn-copy-url").addEventListener("click", async () => {
      const url = $("connect-url-text").textContent;
      try {
        await navigator.clipboard.writeText(url);
        showToast("URL copied");
      } catch {
        showToast("Copy manually: " + url);
      }
    });
    $("btn-rotate-pin").addEventListener("click", async () => {
      const res = await apiFetch("/api/pairing/rotate", { method: "POST" });
      if (!res.ok) {
        const d = await res.json().catch(() => ({}));
        showToast(d.error || "Failed to rotate PIN");
        return;
      }
      lastQrKey = "";
      await refreshHostState();
      showToast("Generated a new one-time PIN");
    });
    $("btn-revoke-sessions").addEventListener("click", async () => {
      const res = await apiFetch("/api/pairing/revoke", { method: "POST" });
      if (!res.ok) {
        const d = await res.json().catch(() => ({}));
        showToast(d.error || "Failed to disconnect devices");
        return;
      }
      lastQrKey = "";
      await refreshHostState();
      showToast("Disconnected all paired devices");
    });

    // File & folder selection
    $("btn-pick-files").addEventListener("click", () => $("input-files").click());
    $("btn-pick-folder").addEventListener("click", () => $("input-folder").click());
    $("input-files").addEventListener("change", (e) => {
      const list = Array.from(e.target.files || []).map((f) => ({ file: f, relPath: f.name }));
      addFilesToQueue(list);
      e.target.value = "";
    });
    $("input-folder").addEventListener("change", (e) => {
      const list = Array.from(e.target.files || []).map((f) => ({
        file: f,
        relPath: f.webkitRelativePath || f.name,
      }));
      addFilesToQueue(list);
      e.target.value = "";
    });

    const dz = $("dropzone");
    ["dragenter", "dragover"].forEach((ev) => {
      dz.addEventListener(ev, (e) => {
        e.preventDefault();
        dz.classList.add("dragover");
      });
    });
    ["dragleave", "drop"].forEach((ev) => {
      dz.addEventListener(ev, (e) => {
        e.preventDefault();
        dz.classList.remove("dragover");
      });
    });
    dz.addEventListener("drop", async (e) => {
      const items = await collectDroppedItems(e.dataTransfer);
      addFilesToQueue(items);
    });

    $("btn-clear-queue").addEventListener("click", () => {
      selectedQueue = [];
      renderQueue();
    });
    $("btn-start-upload").addEventListener("click", () => runChunkedUpload(false));
    $("btn-stage-anyway").addEventListener("click", () => runChunkedUpload(true));

    // Advanced path share
    $("share-path-form").addEventListener("submit", async (e) => {
      e.preventDefault();
      const input = $("share-path-input");
      const path = input.value.trim();
      if (!path) return;
      const res = await apiFetch("/api/shared/register", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ path }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        showToast(data.error || "Could not share path");
        return;
      }
      input.value = "";
      showToast(`Staged ${data.items?.length || 1} file(s) live`);
      refreshShared();
    });

    // Probe peer
    $("probe-peer-form").addEventListener("submit", async (e) => {
      e.preventDefault();
      const address = $("probe-peer-input").value.trim();
      if (!address) return;
      const res = await apiFetch("/api/peers/probe", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ address }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        showToast(data.error || "No BeamDrop device responded");
        return;
      }
      showToast(`Found ${data.peer.device_name}`);
      refreshPeers();
    });

    // Settings modal
    $("btn-open-settings").addEventListener("click", () => {
      $("settings-status-msg").textContent = "";
      $("settings-modal").classList.remove("hidden");
    });
    $("btn-close-settings").addEventListener("click", () => $("settings-modal").classList.add("hidden"));
    $("settings-form").addEventListener("submit", async (e) => {
      e.preventDefault();
      const res = await apiFetch("/api/host/settings", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          device_name: $("setting-device-name").value.trim(),
          receive_dir: $("setting-receive-dir").value.trim(),
          require_manual_approval: $("setting-manual-approval").checked,
          auto_rotate_pin: $("setting-auto-rotate").checked,
        }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        $("settings-status-msg").textContent = data.error || "Failed to save";
        return;
      }
      $("settings-status-msg").textContent = "Saved";
      await refreshHostState();
      setTimeout(() => $("settings-modal").classList.add("hidden"), 450);
    });

    $("btn-quit-app").addEventListener("click", async () => {
      await apiFetch("/api/host/shutdown", { method: "POST" }).catch(() => {});
      stopLiveSync();
      showToast("BeamDrop stopped — you can close this window.");
      setTimeout(() => window.close(), 300);
    });

    // Peer send modal
    $("btn-close-peer-send").addEventListener("click", () => $("peer-send-modal").classList.add("hidden"));
    $("peer-send-form").addEventListener("submit", async (e) => {
      e.preventDefault();
      const errEl = $("peer-send-error");
      const statusEl = $("peer-send-status");
      const btn = $("btn-submit-peer-send");
      errEl.classList.add("hidden");
      btn.disabled = true;
      statusEl.textContent = "Encrypting & sending…";
      try {
        const res = await apiFetch("/api/peer-send", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            target_addr: $("peer-send-addr").value.trim(),
            pin: $("peer-send-pin").value.trim(),
            paths: [$("peer-send-paths").value.trim()],
          }),
        });
        const data = await res.json().catch(() => ({}));
        if (!res.ok) throw new Error(data.error || "Peer send failed");
        showToast(`Encrypted transfer complete (${data.result.files_sent} file(s), SHA-256 verified)`);
        $("peer-send-modal").classList.add("hidden");
        refreshTransfers();
      } catch (err) {
        errEl.textContent = err.message;
        errEl.classList.remove("hidden");
        statusEl.textContent = "";
      } finally {
        btn.disabled = false;
      }
    });

    $("btn-close-digest").addEventListener("click", () => $("digest-modal").classList.add("hidden"));
    $("btn-copy-digest").addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(currentDigest);
        showToast("SHA-256 copied");
      } catch {
        showToast("Copy from box manually");
      }
    });

    ["settings-modal", "peer-send-modal", "digest-modal"].forEach((id) => {
      $(id).addEventListener("click", (e) => {
        if (e.target.id === id) $(id).classList.add("hidden");
      });
    });

    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState === "visible" && !$("workspace").classList.contains("hidden")) {
        refreshAllData();
        if (!sseConnected) connectSSE();
      }
    });
  }

  init();
})();
