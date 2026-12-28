import { useState } from "react";
import {
  ArrowLeft,
  CheckCircle2,
  File as FileIcon,
  FolderPlus,
  Laptop,
  Monitor,
  Plus,
  Radar,
  ShieldCheck,
  Smartphone,
  Trash2,
  X,
  AlertCircle,
} from "lucide-react";
import { formatBytes, formatEta, formatSpeed, isAndroidRuntime } from "../api/beamshare";
import type { DiscoveredDevice, SelectedFile, TransferSnapshot } from "../types";

type SendStep =
  | "select"
  | "discover"
  | "waiting"
  | "transferring"
  | "completed"
  | "cancelled"
  | "error";

function ReceiverIcon({ platform }: { platform: string }) {
  const p = platform.toLowerCase();
  if (p.includes("android") || p.includes("ios") || p.includes("phone")) {
    return <Smartphone className="h-6 w-6" />;
  }
  if (p.includes("windows") || p.includes("linux") || p.includes("mac")) {
    return <Laptop className="h-6 w-6" />;
  }
  return <Monitor className="h-6 w-6" />;
}

export function SendScreen({
  files,
  devices,
  activeTransfer,
  statusMessage,
  errorMessage,
  onPickFiles,
  onPickFolder,
  onRemoveFile,
  onConnectAndSend,
  onAddManual,
  onCancel,
  onReset,
  onBack,
}: {
  files: SelectedFile[];
  devices: DiscoveredDevice[];
  activeTransfer: TransferSnapshot | null;
  statusMessage: string;
  errorMessage: string | null;
  onPickFiles: () => void;
  onPickFolder: () => void;
  onRemoveFile: (id: string) => void;
  onConnectAndSend: (device: DiscoveredDevice) => void;
  onAddManual: (ip: string, port: number) => Promise<DiscoveredDevice>;
  onCancel: () => void;
  onReset: (keepFiles?: boolean) => void;
  onBack: () => void;
}) {
  const [discovering, setDiscovering] = useState(false);
  const [manualOpen, setManualOpen] = useState(false);
  const [manualAddr, setManualAddr] = useState("");
  const [manualErr, setManualErr] = useState("");

  const totalBytes = files.reduce((acc, f) => acc + f.size, 0);

  let step: SendStep = "select";
  if (activeTransfer) {
    if (activeTransfer.state === "completed") step = "completed";
    else if (activeTransfer.state === "cancelled" || activeTransfer.state === "rejected")
      step = "cancelled";
    else if (activeTransfer.state === "failed") step = "error";
    else if (activeTransfer.state === "transferring") step = "transferring";
    else step = "waiting";
  } else if (errorMessage) {
    step = "error";
  } else if (discovering) {
    step = "discover";
  }

  async function handleManualSubmit(e: React.FormEvent) {
    e.preventDefault();
    setManualErr("");
    const trimmed = manualAddr.trim();
    if (!trimmed) return;
    const [ip, portStr] = trimmed.includes(":") ? trimmed.split(":") : [trimmed, "47700"];
    const port = Number(portStr);
    if (!ip || !Number.isFinite(port) || port < 1 || port > 65535) {
      setManualErr("Enter a valid IP or IP:port (e.g. 192.168.43.1:47700).");
      return;
    }
    const dev = await onAddManual(ip, port);
    setManualAddr("");
    setManualOpen(false);
    onConnectAndSend(dev);
  }

  const pct =
    activeTransfer && activeTransfer.total_bytes > 0
      ? Math.min(100, Math.round((activeTransfer.bytes_transferred / activeTransfer.total_bytes) * 100))
      : 100;

  return (
    <div className="space-y-5">
      {/* Header row */}
      <div className="flex items-center justify-between">
        <button
          type="button"
          onClick={() => {
            if (step === "waiting" || step === "transferring") {
              onCancel();
            }
            onBack();
          }}
          className="inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-sm font-semibold text-slate-600 transition hover:bg-slate-200/70 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          <ArrowLeft className="h-4 w-4" />
          Back
        </button>
        <span className="text-xs font-semibold uppercase tracking-wider text-slate-400">
          {step === "select"
            ? "Step 1 · Select Files"
            : step === "discover"
              ? "Step 2 · Choose Receiver"
              : step === "waiting"
                ? "Step 3 · Request Sent"
                : step === "transferring"
                  ? "Transferring (TLS 1.3)"
                  : step === "completed"
                    ? "Completed"
                    : "Transfer Stopped"}
        </span>
      </div>

      {/* STEP 1: Selected Files Screen */}
      {step === "select" && (
        <section className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="mb-5 flex flex-wrap items-start justify-between gap-3">
            <div>
              <h2 className="text-xl font-bold text-slate-900 dark:text-white">
                {files.length === 0 ? "Choose files to send" : `${files.length} file${files.length === 1 ? "" : "s"} selected`}
              </h2>
              <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
                Total size:{" "}
                <span className="font-semibold text-slate-900 dark:text-white">
                  {formatBytes(totalBytes)}
                </span>
              </p>
            </div>
            <div className="flex gap-2">
              <button
                type="button"
                onClick={onPickFiles}
                className="inline-flex items-center gap-1.5 rounded-full bg-slate-100 px-3.5 py-2 text-xs font-semibold text-slate-800 transition hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
              >
                <Plus className="h-4 w-4" />
                Add Files
              </button>
              {!isAndroidRuntime() && (
                <button
                  type="button"
                  onClick={onPickFolder}
                  className="inline-flex items-center gap-1.5 rounded-full bg-slate-100 px-3.5 py-2 text-xs font-semibold text-slate-800 transition hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
                >
                  <FolderPlus className="h-4 w-4" />
                  Folder
                </button>
              )}
            </div>
          </div>

          {files.length === 0 ? (
            <button
              type="button"
              onClick={onPickFiles}
              className="flex w-full flex-col items-center justify-center rounded-2xl border-2 border-dashed border-slate-200 bg-slate-50 px-6 py-12 text-center transition hover:border-blue-400 hover:bg-blue-50/40 dark:border-slate-700 dark:bg-slate-800/50 dark:hover:border-blue-500"
            >
              <div className="mb-3 flex h-14 w-14 items-center justify-center rounded-2xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
                <Plus className="h-7 w-7" />
              </div>
              <p className="text-base font-semibold text-slate-900 dark:text-white">
                Tap to select one or multiple files
              </p>
              <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                Direct encrypted TCP transfer · No cloud · No size limit
              </p>
            </button>
          ) : (
            <>
              <div className={`${isAndroidRuntime() ? "max-h-72" : "max-h-[56vh]"} space-y-2 overflow-y-auto pr-1`}>
                {files.map((f) => (
                  <div
                    key={f.id}
                    className="flex items-center gap-3 rounded-2xl border border-slate-200/80 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-800/70"
                  >
                    <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-white text-blue-600 shadow-xs dark:bg-slate-900 dark:text-blue-400">
                      <FileIcon className="h-5 w-5" />
                    </div>
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-sm font-semibold text-slate-900 dark:text-white">
                        {f.rel_path}
                      </p>
                      <p className="text-xs text-slate-500 dark:text-slate-400">
                        {f.file_type} · {formatBytes(f.size)}
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => onRemoveFile(f.id)}
                      className="rounded-full p-1.5 text-slate-400 transition hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-500/15 dark:hover:text-rose-400"
                      aria-label={`Remove ${f.name}`}
                    >
                      <Trash2 className="h-4 w-4" />
                    </button>
                  </div>
                ))}
              </div>

              <div className="mt-6 flex items-center justify-between gap-3 border-t border-slate-100 pt-5 dark:border-slate-800">
                <div className="text-xs text-slate-500 dark:text-slate-400">
                  Ready to discover nearby receivers
                </div>
                <button
                  type="button"
                  onClick={() => setDiscovering(true)}
                  className="inline-flex items-center gap-2 rounded-full bg-blue-600 px-6 py-3 text-sm font-bold text-white shadow-md shadow-blue-600/25 transition hover:bg-blue-700 active:scale-[0.98]"
                >
                  <Radar className="h-4 w-4" />
                  Connect to Receiver
                </button>
              </div>
            </>
          )}
        </section>
      )}

      {/* STEP 2: Discover Nearby Receivers */}
      {step === "discover" && (
        <section className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="flex items-start justify-between gap-3">
            <div>
              <h2 className="text-xl font-bold text-slate-900 dark:text-white">
                Looking for nearby devices…
              </h2>
              <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
                Sending {files.length} file{files.length === 1 ? "" : "s"} ({formatBytes(totalBytes)})
              </p>
            </div>
            <button
              type="button"
              onClick={() => setDiscovering(false)}
              className="inline-flex items-center gap-1 rounded-full border border-slate-200 px-3 py-1.5 text-xs font-semibold text-slate-600 transition hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              <X className="h-3.5 w-3.5" />
              Cancel
            </button>
          </div>

          <div className="my-7 flex justify-center">
            <div className="relative flex h-20 w-20 items-center justify-center">
              <span className="animate-pulse-ring absolute inset-0 rounded-full bg-blue-500/30" />
              <div className="relative flex h-16 w-16 items-center justify-center rounded-full bg-blue-600 text-white shadow-lg shadow-blue-600/30">
                <Radar className="h-8 w-8" />
              </div>
            </div>
          </div>

          {devices.length === 0 ? (
            <p className="text-center text-sm text-slate-500 dark:text-slate-400">
              Make sure the receiving device has Beamshare open with <strong>Visibility enabled</strong> on the same Wi-Fi or mobile hotspot.
            </p>
          ) : (
            <div className={`grid gap-3 sm:grid-cols-2 ${isAndroidRuntime() ? "" : "lg:grid-cols-3"}`}>
              {devices.map((dev) => (
                <button
                  key={dev.device_id}
                  type="button"
                  onClick={() => onConnectAndSend(dev)}
                  className="flex items-center gap-3.5 rounded-2xl border border-slate-200 bg-slate-50 p-4 text-left transition hover:-translate-y-0.5 hover:border-blue-500 hover:bg-blue-50/60 hover:shadow-md dark:border-slate-700 dark:bg-slate-800/80 dark:hover:border-blue-400"
                >
                  <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-2xl bg-white text-blue-600 shadow-sm dark:bg-slate-900 dark:text-blue-400">
                    <ReceiverIcon platform={dev.platform} />
                  </div>
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-bold text-slate-900 dark:text-white">
                      {dev.device_name}
                    </p>
                    <p className="truncate font-mono text-[11px] text-slate-500 dark:text-slate-400">
                      {dev.ip}:{dev.port} · {dev.discovered_via.toUpperCase()}
                    </p>
                  </div>
                </button>
              ))}
            </div>
          )}

          {/* Direct IP fallback for strict hotspots where mDNS multicast is blocked */}
          <div className="mt-6 border-t border-slate-100 pt-4 text-center dark:border-slate-800">
            {!manualOpen ? (
              <button
                type="button"
                onClick={() => setManualOpen(true)}
                className="text-xs font-semibold text-blue-600 hover:underline dark:text-blue-400"
              >
                Don’t see your device? Enter hotspot IP manually
              </button>
            ) : (
              <form onSubmit={handleManualSubmit} className="mx-auto flex max-w-sm flex-col gap-2">
                <div className="flex gap-2">
                  <input
                    type="text"
                    placeholder="e.g. 192.168.43.1:47700"
                    value={manualAddr}
                    onChange={(e) => setManualAddr(e.target.value)}
                    className="min-w-0 flex-1 rounded-full border border-slate-200 bg-slate-50 px-4 py-2 font-mono text-xs text-slate-900 outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-800 dark:text-white"
                  />
                  <button
                    type="submit"
                    className="rounded-full bg-blue-600 px-4 py-2 text-xs font-semibold text-white hover:bg-blue-700"
                  >
                    Connect
                  </button>
                </div>
                {manualErr && <p className="text-xs text-rose-500">{manualErr}</p>}
              </form>
            )}
          </div>
        </section>
      )}

      {/* STEP 3: Waiting for Receiver Acceptance */}
      {step === "waiting" && activeTransfer && (
        <section className="flex flex-col items-center rounded-3xl border border-slate-200 bg-white px-6 py-10 text-center shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="relative mb-6 flex h-24 w-24 items-center justify-center">
            <span className="animate-pulse-ring absolute inset-0 rounded-full bg-blue-500/25" />
            <div className="relative flex h-20 w-20 items-center justify-center rounded-full bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
              <ShieldCheck className="h-9 w-9" />
            </div>
          </div>
          <h2 className="text-xl font-bold text-slate-900 dark:text-white">
            Waiting for {activeTransfer.peer_name}
          </h2>
          <p className="mt-1.5 max-w-sm text-sm text-slate-500 dark:text-slate-400">
            {statusMessage || "A connection request was sent over TLS. Transfer starts only after they tap Accept."}
          </p>
          <button
            type="button"
            onClick={onCancel}
            className="mt-7 inline-flex items-center gap-1.5 rounded-full border border-rose-200 bg-rose-50 px-5 py-2.5 text-sm font-semibold text-rose-600 transition hover:bg-rose-100 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-400"
          >
            <X className="h-4 w-4" />
            Cancel Request
          </button>
        </section>
      )}

      {/* STEP 4: Active Transfer Progress */}
      {step === "transferring" && activeTransfer && (
        <section className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="flex items-start justify-between gap-3">
            <div>
              <h2 className="text-xl font-bold text-slate-900 dark:text-white">
                Sending to {activeTransfer.peer_name}
              </h2>
              <p className="mt-0.5 truncate text-sm text-slate-500 dark:text-slate-400">
                {activeTransfer.current_file}
              </p>
            </div>
            <span className="rounded-full bg-blue-50 px-3 py-1 font-mono text-sm font-bold text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
              {pct}%
            </span>
          </div>

          <div className="mt-6 h-3 w-full overflow-hidden rounded-full bg-slate-100 dark:bg-slate-800">
            <div
              className="h-full rounded-full bg-gradient-to-r from-blue-600 to-sky-400 transition-all duration-150"
              style={{ width: `${pct}%` }}
            />
          </div>

          <div className="mt-3 flex flex-wrap items-center justify-between gap-2 font-mono text-xs text-slate-500 dark:text-slate-400">
            <span>
              {formatBytes(activeTransfer.bytes_transferred)} / {formatBytes(activeTransfer.total_bytes)}
            </span>
            <span>
              {formatSpeed(activeTransfer.speed_bps)}
              {formatEta(activeTransfer.total_bytes - activeTransfer.bytes_transferred, activeTransfer.speed_bps)
                ? ` · ${formatEta(activeTransfer.total_bytes - activeTransfer.bytes_transferred, activeTransfer.speed_bps)}`
                : ""}
            </span>
          </div>

          <div className="mt-6 flex justify-end">
            <button
              type="button"
              onClick={onCancel}
              className="inline-flex items-center gap-1.5 rounded-full border border-rose-200 bg-rose-50 px-5 py-2.5 text-sm font-semibold text-rose-600 transition hover:bg-rose-100 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-400"
            >
              <X className="h-4 w-4" />
              Cancel Transfer
            </button>
          </div>
        </section>
      )}

      {/* STEP 5: Completed */}
      {step === "completed" && activeTransfer && (
        <section className="flex flex-col items-center rounded-3xl border border-emerald-200 bg-white px-6 py-10 text-center shadow-sm dark:border-emerald-500/30 dark:bg-slate-900">
          <div className="mb-4 flex h-16 w-16 items-center justify-center rounded-full bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400">
            <CheckCircle2 className="h-9 w-9" />
          </div>
          <h2 className="text-xl font-bold text-slate-900 dark:text-white">
            Sent to {activeTransfer.peer_name}
          </h2>
          <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
            {activeTransfer.files.length} file{activeTransfer.files.length === 1 ? "" : "s"} ({formatBytes(activeTransfer.total_bytes)}) · SHA-256 verified
          </p>
          <div className="mt-6 flex gap-3">
            <button
              type="button"
              onClick={() => {
                setDiscovering(false);
                onReset(false);
              }}
              className="rounded-full bg-blue-600 px-6 py-2.5 text-sm font-semibold text-white transition hover:bg-blue-700"
            >
              Send More Files
            </button>
            <button
              type="button"
              onClick={onBack}
              className="rounded-full border border-slate-200 px-5 py-2.5 text-sm font-semibold text-slate-700 transition hover:bg-slate-100 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
            >
              Done
            </button>
          </div>
        </section>
      )}

      {/* CANCELLED / ERROR */}
      {(step === "cancelled" || step === "error") && (
        <section className="flex flex-col items-center rounded-3xl border border-rose-200 bg-white px-6 py-10 text-center shadow-sm dark:border-rose-500/30 dark:bg-slate-900">
          <div className="mb-4 flex h-16 w-16 items-center justify-center rounded-full bg-rose-50 text-rose-600 dark:bg-rose-500/15 dark:text-rose-400">
            <AlertCircle className="h-9 w-9" />
          </div>
          <h2 className="text-xl font-bold text-slate-900 dark:text-white">
            {activeTransfer?.state === "rejected"
              ? "Request declined"
              : step === "cancelled"
                ? "Transfer cancelled"
                : "Transfer interrupted"}
          </h2>
          <p className="mt-1 max-w-sm text-sm text-slate-500 dark:text-slate-400">
            {activeTransfer?.error || errorMessage || "The connection was stopped before completing."}
          </p>
          <div className="mt-6 flex gap-3">
            <button
              type="button"
              onClick={() => {
                onReset(true);
                setDiscovering(true);
              }}
              className="rounded-full bg-blue-600 px-5 py-2.5 text-sm font-semibold text-white hover:bg-blue-700"
            >
              Try Again
            </button>
            <button
              type="button"
              onClick={() => {
                setDiscovering(false);
                onReset(false);
              }}
              className="rounded-full border border-slate-200 px-5 py-2.5 text-sm font-semibold text-slate-700 dark:border-slate-700 dark:text-slate-200"
            >
              Back to Files
            </button>
          </div>
        </section>
      )}
    </div>
  );
}
