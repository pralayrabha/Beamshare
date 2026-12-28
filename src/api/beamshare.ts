import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { isPermissionGranted, requestPermission, sendNotification } from "@tauri-apps/plugin-notification";
import type {
  BeamshareEvent,
  DiscoveredDevice,
  EngineStatus,
  IncomingRequestNotice,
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
  let picked: string | string[] | null;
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

  if (!picked) return [];
  const rawList = Array.isArray(picked) ? picked : [picked];
  const paths = rawList
    .map((p) => (typeof p === "string" ? p : (p as { path?: string })?.path || ""))
    .filter((p) => p.length > 0);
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
