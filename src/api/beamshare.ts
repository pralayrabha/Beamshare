import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { isPermissionGranted, requestPermission, sendNotification } from "@tauri-apps/plugin-notification";
import type {
  BeamshareEvent,
  DiscoveredDevice,
  EngineStatus,
  ExplorerDevice,
  ExplorerProgressEvent,
  FileServerStatus,
  IncomingRequestNotice,
  RemoteFileEntry,
  SelectedFile,
  ThemeMode,
  TransferSnapshot,
} from "../types";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

const previewStatus: EngineStatus = {
  device_id: "preview-local",
  device_name: "My PC (Preview)",
  platform: "linux",
  cert_fingerprint: "9a4f8b2c1d0e",
  transfer_port: 47700,
  visibility_enabled: false,
  local_ips: ["192.168.43.10"],
  download_dir: "~/Downloads/Beamshare",
  theme: "system",
  ble: {
    supported: false,
    active: false,
    note: "Preview mode — open inside the Tauri desktop/Android app for live mDNS, BLE status & TLS networking.",
  },
};

export async function getStatus(): Promise<EngineStatus> {
  if (!isTauriRuntime()) {
    return { ...previewStatus, ble: { ...previewStatus.ble } };
  }
  return invoke<EngineStatus>("get_status");
}

export async function setVisibility(enabled: boolean): Promise<boolean> {
  if (!isTauriRuntime()) {
    previewStatus.visibility_enabled = enabled;
    return enabled;
  }
  return invoke<boolean>("set_visibility", { enabled });
}

export async function listDevices(): Promise<DiscoveredDevice[]> {
  if (!isTauriRuntime()) return [];
  return invoke<DiscoveredDevice[]>("list_devices");
}

export async function addManualDevice(
  ip: string,
  port: number,
  name?: string
): Promise<DiscoveredDevice> {
  if (!isTauriRuntime()) {
    return {
      device_id: `manual-${ip}:${port}`,
      device_name: name || `Device (${ip})`,
      platform: "android",
      ip,
      port,
      discovered_via: "manual",
    };
  }
  return invoke<DiscoveredDevice>("add_manual_device", { ip, port, name: name || null });
}

export function isAndroidRuntime(): boolean {
  return typeof navigator !== "undefined" && /android/i.test(navigator.userAgent);
}

function extractPickedPaths(picked: unknown): string[] {
  if (!picked) return [];
  const rawList = Array.isArray(picked) ? picked : [picked];
  return rawList
    .map((p) => {
      if (typeof p === "string") return p;
      if (p && typeof p === "object") {
        const obj = p as { path?: string; uri?: string };
        return obj.path || obj.uri || "";
      }
      return "";
    })
    .filter((p) => p.length > 0);
}

export async function pickFiles(directory = false): Promise<SelectedFile[]> {
  if (!isTauriRuntime()) {
    return new Promise((resolve) => {
      const input = document.createElement("input");
      input.type = "file";
      input.multiple = true;
      if (directory) {
        (input as HTMLInputElement & { webkitdirectory: boolean }).webkitdirectory = true;
      }
      input.onchange = () => {
        const out: SelectedFile[] = Array.from(input.files || []).map((f, idx) => ({
          id: `prev-${Date.now()}-${idx}`,
          name: f.name,
          rel_path: (f as File & { webkitRelativePath?: string }).webkitRelativePath || f.name,
          size: f.size,
          mime_type: f.type || "application/octet-stream",
          file_type: f.type.startsWith("image/")
            ? "Image"
            : f.type.startsWith("video/")
              ? "Video"
              : f.type.startsWith("audio/")
                ? "Audio"
                : f.name.includes(".")
                  ? f.name.split(".").pop()!.toUpperCase().slice(0, 8)
                  : "File",
          disk_path: f.name,
        }));
        resolve(out);
      };
      input.click();
    });
  }

  const useDirectory = directory && !isAndroidRuntime();
  let picked: unknown;
  try {
    picked = await open({
      multiple: !useDirectory,
      directory: useDirectory,
    });
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    if (/cancel/i.test(msg)) {
      return [];
    }
    throw e;
  }

  const paths = extractPickedPaths(picked);
  if (paths.length === 0) return [];
  return invoke<SelectedFile[]>("inspect_files", { paths });
}

export async function pickDownloadFolder(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  try {
    const picked = await open({ directory: true, multiple: false });
    return typeof picked === "string" ? picked : null;
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    if (/cancel/i.test(msg)) return null;
    throw e;
  }
}

export async function sendFiles(
  target: DiscoveredDevice,
  files: SelectedFile[]
): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("Run inside the Beamshare Tauri app (Windows, Linux, or Android) to send files over TLS.");
  }
  return invoke<string>("send_files", {
    targetIp: target.ip,
    targetPort: target.port,
    targetName: target.device_name,
    expectedFingerprint: target.cert_fingerprint ?? null,
    files,
  });
}

export async function respondToRequest(requestId: string, accept: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("respond_to_request", { requestId, accept });
}

export async function cancelTransfer(transferId: string): Promise<boolean> {
  if (!isTauriRuntime()) return true;
  return invoke<boolean>("cancel_transfer", { transferId });
}

export async function listTransfers(): Promise<TransferSnapshot[]> {
  if (!isTauriRuntime()) return [];
  return invoke<TransferSnapshot[]>("list_transfers");
}

export async function listPendingRequests(): Promise<IncomingRequestNotice[]> {
  if (!isTauriRuntime()) return [];
  return invoke<IncomingRequestNotice[]>("list_pending_requests");
}

export async function updateSettings(patch: {
  device_name?: string;
  download_dir?: string;
  theme?: ThemeMode;
}): Promise<EngineStatus> {
  if (!isTauriRuntime()) {
    if (patch.device_name) previewStatus.device_name = patch.device_name;
    if (patch.download_dir) previewStatus.download_dir = patch.download_dir;
    if (patch.theme) previewStatus.theme = patch.theme;
    return { ...previewStatus, ble: { ...previewStatus.ble } };
  }
  await invoke("update_settings", { patch });
  return getStatus();
}

export async function subscribeEvents(
  handler: (ev: BeamshareEvent) => void
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  const unlisten = await listen<BeamshareEvent>("beamshare://event", (e) => {
    handler(e.payload);
  });
  return unlisten;
}

export async function pushOsNotification(title: string, body: string): Promise<void> {
  if (!isTauriRuntime()) return;
  try {
    let ok = await isPermissionGranted();
    if (!ok) {
      const perm = await requestPermission();
      ok = perm === "granted";
    }
    if (ok) {
      sendNotification({ title, body });
    }
  } catch {
    // Ignore notification permission errors gracefully.
  }
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let val = bytes;
  while (val >= 1024 && i < units.length - 1) {
    val /= 1024;
    i++;
  }
  return `${val.toFixed(i === 0 ? 0 : val >= 100 ? 0 : 1)} ${units[i]}`;
}

export function formatSpeed(bps: number): string {
  if (!Number.isFinite(bps) || bps <= 0) return "0 KB/s";
  return `${formatBytes(bps)}/s`;
}

export function formatEta(remaining: number, bps: number): string {
  if (!Number.isFinite(bps) || bps <= 1024 || remaining <= 0) return "";
  const secs = Math.ceil(remaining / bps);
  if (secs < 60) return `${secs}s left`;
  return `${Math.floor(secs / 60)}m ${secs % 60}s left`;
}

// --- Built-in Android File Access & File Streaming bridge ---

export async function getFileServerStatus(): Promise<FileServerStatus> {
  if (!isTauriRuntime()) {
    return {
      running: false,
      ip: "192.168.43.1",
      port: 8080,
      pin: "",
      root_path: "/storage/emulated/0",
      service_type: "_phonestream._tcp.local.",
      client_connected: false,
      all_files_access: true,
    };
  }
  return invoke<FileServerStatus>("get_file_server_status");
}

export async function openAllFilesAccess(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("explorer_open_all_files_access");
}

export async function openExternalUrl(url: string): Promise<void> {
  if (!isTauriRuntime()) {
    window.open(url, "_blank", "noopener,noreferrer");
    return;
  }
  try {
    await invoke("open_external_url", { url });
  } catch {
    window.open(url, "_blank", "noopener,noreferrer");
  }
}

export async function openStreamUrl(url: string, mime = "*/*"): Promise<void> {
  if (!isTauriRuntime()) {
    window.open(url, "_blank", "noopener,noreferrer");
    return;
  }
  await invoke("open_stream_url", { url, mime });
}

export async function startFileServer(opts?: {
  rootPath?: string;
  pin?: string;
  port?: number;
}): Promise<FileServerStatus> {
  if (!isTauriRuntime()) {
    return {
      running: true,
      ip: "192.168.43.1",
      port: opts?.port || 8080,
      pin: opts?.pin || "482910",
      root_path: opts?.rootPath || "/storage/emulated/0",
      service_type: "_phonestream._tcp.local.",
      client_connected: false,
      all_files_access: true,
    };
  }
  return invoke<FileServerStatus>("start_file_server", {
    rootPath: opts?.rootPath ?? null,
    pin: opts?.pin ?? null,
    port: opts?.port ?? null,
  });
}

export async function stopFileServer(): Promise<FileServerStatus> {
  if (!isTauriRuntime()) {
    return getFileServerStatus();
  }
  return invoke<FileServerStatus>("stop_file_server");
}

export async function discoverExplorerDevices(): Promise<ExplorerDevice[]> {
  if (!isTauriRuntime()) return [];
  return invoke<ExplorerDevice[]>("explorer_discover_devices");
}

export async function listExplorerFiles(
  host: string,
  port: number,
  pin: string,
  path: string
): Promise<RemoteFileEntry[]> {
  if (!isTauriRuntime()) {
    throw new Error("Open Beamshare desktop/Android app to browse remote phones.");
  }
  return invoke<RemoteFileEntry[]>("explorer_list_files", { host, port, pin, path });
}

export async function disconnectExplorer(
  host: string,
  port: number,
  pin: string
): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("explorer_disconnect", { host, port, pin }).catch(() => {});
}

export async function getExplorerStreamToken(
  host: string,
  port: number,
  pin: string
): Promise<string> {
  if (!isTauriRuntime()) return "preview";
  return invoke<string>("explorer_get_stream_token", { host, port, pin });
}

export function buildStreamUrl(
  host: string,
  port: number,
  remotePath: string,
  token: string
): string {
  const cleanHost = host.trim().replace(/^https?:\/\//, "").replace(/\/+$/, "");
  const q = new URLSearchParams({ path: remotePath, token });
  return `http://${cleanHost}:${port}/api/download?${q.toString()}`;
}

export async function cancelExplorerTransfer(transferId: string): Promise<boolean> {
  if (!isTauriRuntime()) return true;
  return invoke<boolean>("explorer_cancel_transfer", { transferId });
}

export async function subscribeExplorerProgress(
  handler: (ev: ExplorerProgressEvent) => void
): Promise<() => void> {
  if (!isTauriRuntime()) return () => {};
  return listen<ExplorerProgressEvent>("explorer://transfer-progress", (e) => {
    handler(e.payload);
  });
}

export async function downloadExplorerFile(
  host: string,
  port: number,
  pin: string,
  remotePath: string,
  filename: string,
  openAfter: boolean,
  opts?: { transferId?: string; destMode?: "stream" | "save" }
): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("Open Beamshare app to download or stream files.");
  }
  return invoke<string>("explorer_download_file", {
    host,
    port,
    pin,
    remotePath,
    filename,
    openAfter,
    transferId: opts?.transferId ?? null,
    destMode: opts?.destMode ?? "save",
  });
}

export async function pickRawUploadPaths(): Promise<string[]> {
  if (!isTauriRuntime()) return [];
  try {
    const picked = await open({ multiple: true, directory: false });
    return extractPickedPaths(picked);
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    if (/cancel/i.test(msg)) return [];
    throw e;
  }
}

export async function uploadExplorerFiles(
  host: string,
  port: number,
  pin: string,
  remoteDir: string,
  localPaths: string[],
  transferId?: string
): Promise<{ name: string; size: number }[]> {
  if (!isTauriRuntime()) {
    throw new Error("Open Beamshare app to upload files.");
  }
  return invoke<{ name: string; size: number }[]>("explorer_upload_files", {
    host,
    port,
    pin,
    remoteDir,
    localPaths,
    transferId: transferId ?? null,
  });
}

export async function moveExplorerEntry(
  host: string,
  port: number,
  pin: string,
  src: string,
  destDir: string
): Promise<RemoteFileEntry> {
  if (!isTauriRuntime()) {
    throw new Error("Open Beamshare app to move files.");
  }
  return invoke<RemoteFileEntry>("explorer_move_entry", { host, port, pin, src, destDir });
}

export async function copyExplorerEntry(
  host: string,
  port: number,
  pin: string,
  src: string,
  destDir: string
): Promise<RemoteFileEntry> {
  if (!isTauriRuntime()) {
    throw new Error("Open Beamshare app to copy files.");
  }
  return invoke<RemoteFileEntry>("explorer_copy_entry", { host, port, pin, src, destDir });
}

export async function deleteExplorerEntry(
  host: string,
  port: number,
  pin: string,
  remotePath: string
): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("explorer_delete_entry", { host, port, pin, remotePath });
}

export function formatEtaSeconds(secs?: number | null): string {
  if (secs == null || !Number.isFinite(secs) || secs < 0) return "";
  if (secs === 0) return "Almost done";
  if (secs < 60) return `${secs}s left`;
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `${m}m ${s}s left`;
}
