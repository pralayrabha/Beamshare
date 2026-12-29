import {
  ArrowLeft,
  Check,
  CheckCircle2,
  EyeOff,
  File as FileIcon,
  FolderOpen,
  Laptop,
  Radio,
  ShieldCheck,
  Smartphone,
  X,
} from "lucide-react";
import { formatBytes, formatEta, formatSpeed, isAndroidRuntime } from "../api/beamshare";
import type { EngineStatus, IncomingRequestNotice, TransferSnapshot } from "../types";

function SenderIcon({ platform }: { platform: string }) {
  const p = platform.toLowerCase();
  if (p.includes("android") || p.includes("ios")) return <Smartphone className="h-6 w-6" />;
  return <Laptop className="h-6 w-6" />;
}

export function ReceiveScreen({
  status,
  pendingRequests,
  activeReceive,
  recentReceives,
  onToggleVisibility,
  onRespond,
  onCancel,
  onBack,
}: {
  status: EngineStatus;
  pendingRequests: IncomingRequestNotice[];
  activeReceive: TransferSnapshot | null;
  recentReceives: TransferSnapshot[];
  onToggleVisibility: () => void;
  onRespond: (requestId: string, accept: boolean) => void;
  onCancel: (transferId: string) => void;
  onBack: () => void;
}) {
  const isDesktop = !isAndroidRuntime();
  const pct =
    activeReceive && activeReceive.total_bytes > 0
      ? Math.min(100, Math.round((activeReceive.bytes_transferred / activeReceive.total_bytes) * 100))
      : 100;

  return (
    <div className="space-y-5">
      <div className="flex items-center justify-between">
        <button
          type="button"
          onClick={onBack}
          className="inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-sm font-semibold text-slate-600 transition hover:bg-slate-200/70 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          <ArrowLeft className="h-4 w-4" />
          Back
        </button>
        <span className="text-xs font-semibold uppercase tracking-wider text-slate-400">
          Receive Mode
        </span>
      </div>

      <div className={isDesktop && recentReceives.length > 0 ? "grid gap-5 lg:grid-cols-12 lg:items-start" : "space-y-5"}>
      <div className={isDesktop && recentReceives.length > 0 ? "space-y-5 lg:col-span-7" : "space-y-5"}>
      {/* Visibility Toggle Card */}
      <section className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div className="flex items-center gap-4">
            <div className="relative flex h-14 w-14 shrink-0 items-center justify-center">
              {status.visibility_enabled && (
                <span className="animate-pulse-ring absolute inset-0 rounded-full bg-emerald-500/25" />
              )}
              <div
                className={`relative flex h-12 w-12 items-center justify-center rounded-2xl ${
                  status.visibility_enabled
                    ? "bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400"
                    : "bg-slate-100 text-slate-500 dark:bg-slate-800 dark:text-slate-400"
                }`}
              >
                {status.visibility_enabled ? <Radio className="h-6 w-6" /> : <EyeOff className="h-6 w-6" />}
              </div>
            </div>
            <div>
              <h2 className="text-lg font-bold text-slate-900 dark:text-white">
                {status.visibility_enabled ? "Ready to receive" : "Receiving mode is off"}
              </h2>
              <p className="text-xs text-slate-500 dark:text-slate-400">
                {activeReceive
                  ? "Connected — file transfer in progress"
                  : status.visibility_enabled
                    ? `Discoverable as “${status.device_name}” · ${status.local_ips[0] || "local"}:${status.transfer_port}`
                    : "Turn on visibility so nearby senders can find this device."}
              </p>
            </div>
          </div>

          <button
            type="button"
            role="switch"
            aria-checked={status.visibility_enabled}
            onClick={onToggleVisibility}
            className={`relative inline-flex h-8 w-14 shrink-0 cursor-pointer items-center rounded-full transition ${
              status.visibility_enabled ? "bg-emerald-500" : "bg-slate-300 dark:bg-slate-700"
            }`}
          >
            <span
              className={`inline-block h-6 w-6 transform rounded-full bg-white shadow transition ${
                status.visibility_enabled ? "translate-x-7" : "translate-x-1"
              }`}
            />
          </button>
        </div>

        <div className="mt-4 flex flex-wrap items-center gap-2 border-t border-slate-100 pt-3.5 text-xs text-slate-500 dark:border-slate-800 dark:text-slate-400">
          <FolderOpen className="h-3.5 w-3.5" />
          <span className="truncate font-mono">{status.download_dir}</span>
          <span className="ml-auto inline-flex items-center gap-1 font-semibold text-emerald-600 dark:text-emerald-400">
            <ShieldCheck className="h-3.5 w-3.5" />
            Approval required
          </span>
        </div>
      </section>

      {/* Incoming Connection Requests (NEVER auto-accepted!) */}
      {pendingRequests.map((req) => (
        <section
          key={req.request_id}
          className="rounded-3xl border-2 border-blue-500 bg-white p-6 shadow-xl shadow-blue-500/10 dark:bg-slate-900"
        >
          <div className="mb-4 flex items-center gap-3.5">
            <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-2xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
              <SenderIcon platform={req.sender_platform} />
            </div>
            <div className="min-w-0 flex-1">
              <p className="text-xs font-bold uppercase tracking-wide text-blue-600 dark:text-blue-400">
                Incoming Request
              </p>
              <h3 className="truncate text-lg font-bold text-slate-900 dark:text-white">
                {req.sender_name}
              </h3>
              <p className="text-xs text-slate-500 dark:text-slate-400">
                {req.files.length} file{req.files.length === 1 ? "" : "s"} ·{" "}
                {formatBytes(req.total_bytes)}
              </p>
            </div>
          </div>

          <div className="mb-5 max-h-40 space-y-1.5 overflow-y-auto rounded-2xl bg-slate-50 p-3 dark:bg-slate-800/60">
            {req.files.map((f) => (
              <div key={f.id} className="flex items-center justify-between gap-2 text-xs">
                <span className="flex min-w-0 items-center gap-1.5 font-medium text-slate-800 dark:text-slate-200">
                  <FileIcon className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                  <span className="truncate">{f.rel_path}</span>
                </span>
                <span className="shrink-0 font-mono text-slate-500">{formatBytes(f.size)}</span>
              </div>
            ))}
          </div>

          <div className="grid grid-cols-2 gap-3">
            <button
              type="button"
              onClick={() => onRespond(req.request_id, false)}
              className="inline-flex items-center justify-center gap-1.5 rounded-full border border-rose-200 bg-rose-50 py-3 text-sm font-bold text-rose-600 transition hover:bg-rose-100 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-400"
            >
              <X className="h-4 w-4" />
              Reject
            </button>
            <button
              type="button"
              onClick={() => onRespond(req.request_id, true)}
              className="inline-flex items-center justify-center gap-1.5 rounded-full bg-emerald-600 py-3 text-sm font-bold text-white shadow-md shadow-emerald-600/20 transition hover:bg-emerald-700"
            >
              <Check className="h-4 w-4" />
              Accept
            </button>
          </div>
        </section>
      ))}

      {/* Active Incoming Transfer Progress */}
      {activeReceive && activeReceive.state === "transferring" && (
        <section className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="flex items-start justify-between gap-3">
            <div>
              <h3 className="text-lg font-bold text-slate-900 dark:text-white">
                Receiving from {activeReceive.peer_name}
              </h3>
              <p className="truncate text-sm text-slate-500 dark:text-slate-400">
                {activeReceive.current_file}
              </p>
            </div>
            <span className="rounded-full bg-emerald-50 px-3 py-1 font-mono text-sm font-bold text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400">
              {pct}%
            </span>
          </div>

          <div className="mt-5 h-3 w-full overflow-hidden rounded-full bg-slate-100 dark:bg-slate-800">
            <div
              className="h-full rounded-full bg-gradient-to-r from-emerald-500 to-teal-400 transition-all duration-150"
              style={{ width: `${pct}%` }}
            />
          </div>

          <div className="mt-2.5 flex flex-wrap items-center justify-between font-mono text-xs text-slate-500 dark:text-slate-400">
            <span>
              {formatBytes(activeReceive.bytes_transferred)} / {formatBytes(activeReceive.total_bytes)}
            </span>
            <span>
              {formatSpeed(activeReceive.speed_bps)}
              {formatEta(activeReceive.total_bytes - activeReceive.bytes_transferred, activeReceive.speed_bps)
                ? ` · ${formatEta(activeReceive.total_bytes - activeReceive.bytes_transferred, activeReceive.speed_bps)}`
                : ""}
            </span>
          </div>

          <div className="mt-5 flex justify-end">
            <button
              type="button"
              onClick={() => onCancel(activeReceive.transfer_id)}
              className="inline-flex items-center gap-1.5 rounded-full border border-rose-200 bg-rose-50 px-4 py-2 text-xs font-bold text-rose-600 transition hover:bg-rose-100 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-400"
            >
              <X className="h-4 w-4" />
              Disconnect
            </button>
          </div>
        </section>
      )}

      </div>

      {/* Recent Received History */}
      {recentReceives.length > 0 && (
        <section className={`rounded-3xl border border-slate-200 bg-white p-5 shadow-sm dark:border-slate-800 dark:bg-slate-900 ${isDesktop ? "lg:col-span-5" : ""}`}>
          <h3 className="mb-3 text-sm font-bold text-slate-900 dark:text-white">Recent Received</h3>
          <div className="space-y-2">
            {recentReceives.slice(0, 6).map((tr) => (
              <div
                key={tr.transfer_id}
                className="flex items-center justify-between gap-3 rounded-2xl bg-slate-50 p-3 dark:bg-slate-800/60"
              >
                <div className="min-w-0">
                  <p className="truncate text-sm font-semibold text-slate-900 dark:text-white">
                    {tr.peer_name} · {tr.files.length} file{tr.files.length === 1 ? "" : "s"}
                  </p>
                  <p className="text-xs text-slate-500 dark:text-slate-400">
                    {formatBytes(tr.total_bytes)} ·{" "}
                    {tr.state === "completed" ? "Saved & SHA-256 verified" : tr.error || tr.state}
                  </p>
                </div>
                {tr.state === "completed" ? (
                  <CheckCircle2 className="h-5 w-5 shrink-0 text-emerald-500" />
                ) : (
                  <X className="h-5 w-5 shrink-0 text-rose-500" />
                )}
              </div>
            ))}
          </div>
        </section>
      )}
      </div>
    </div>
  );
}
