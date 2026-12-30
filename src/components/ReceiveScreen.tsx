import { AnimatePresence, motion } from "framer-motion";
import {
  ArrowLeft,
  Check,
  CheckCircle2,
  EyeOff,
  File as FileIcon,
  FolderOpen,
  Radio,
  ShieldCheck,
  X,
} from "lucide-react";
import { formatBytes, formatEta, formatSpeed, isAndroidRuntime } from "../api/beamshare";
import type { EngineStatus, IncomingRequestNotice, TransferSnapshot } from "../types";
import { DeviceGlyph, RadarField, TransferProgressRing } from "./BeamAnimations";

export function ReceiveScreen({
  status,
  pendingRequests,
  activeReceive,
  completedReceive,
  recentReceives,
  onToggleVisibility,
  onRespond,
  onCancel,
  onDismissCompleted,
  onBack,
}: {
  status: EngineStatus;
  pendingRequests: IncomingRequestNotice[];
  activeReceive: TransferSnapshot | null;
  completedReceive: TransferSnapshot | null;
  recentReceives: TransferSnapshot[];
  onToggleVisibility: () => void;
  onRespond: (requestId: string, accept: boolean) => void;
  onCancel: (transferId: string) => void;
  onDismissCompleted: () => void;
  onBack: () => void;
}) {
  const isDesktop = !isAndroidRuntime();
  const displayTransfer = activeReceive || completedReceive;
  const isCompleted = Boolean(!activeReceive && completedReceive?.state === "completed");
  const bytesDone = displayTransfer?.bytes_transferred ?? 0;
  const bytesTotal = displayTransfer?.total_bytes ?? 0;
  const remainingBytes = Math.max(0, bytesTotal - bytesDone);
  const pct =
    bytesTotal > 0 ? Math.min(100, (bytesDone / bytesTotal) * 100) : isCompleted ? 100 : 0;
  const etaText =
    activeReceive && remainingBytes > 0
      ? formatEta(remainingBytes, activeReceive.speed_bps)
      : "";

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

      <div
        className={
          isDesktop && recentReceives.length > 0
            ? "grid gap-5 lg:grid-cols-12 lg:items-start"
            : "space-y-5"
        }
      >
        <div
          className={
            isDesktop && recentReceives.length > 0 ? "space-y-5 lg:col-span-7" : "space-y-5"
          }
        >
          {/* Visibility Toggle Card */}
          <motion.section
            initial={{ opacity: 0, y: 12 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.24 }}
            className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900"
          >
            <div className="flex flex-wrap items-center justify-between gap-4">
              <div className="flex items-center gap-4">
                <div className="relative flex h-14 w-14 shrink-0 items-center justify-center">
                  {status.visibility_enabled && (
                    <>
                      <span className="beam-wave absolute inset-0 rounded-full border-2 border-emerald-400/60" />
                      <span className="beam-wave beam-wave-delay-1 absolute inset-0 rounded-full border-2 border-emerald-400/40" />
                    </>
                  )}
                  <div
                    className={`relative flex h-12 w-12 items-center justify-center rounded-2xl transition-colors ${
                      status.visibility_enabled
                        ? "bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400"
                        : "bg-slate-100 text-slate-500 dark:bg-slate-800 dark:text-slate-400"
                    }`}
                  >
                    {status.visibility_enabled ? (
                      <Radio className="h-6 w-6" />
                    ) : (
                      <EyeOff className="h-6 w-6" />
                    )}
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

            {/* Subtle radar preview while waiting for incoming sender */}
            {status.visibility_enabled && pendingRequests.length === 0 && !displayTransfer && (
              <div className="mt-5 flex flex-col items-center justify-center rounded-2xl border border-emerald-100 bg-gradient-to-b from-emerald-50/40 to-transparent py-6 dark:border-emerald-500/15 dark:from-emerald-500/5">
                <RadarField tone="emerald" size="md" active />
                <p className="mt-2 text-xs font-medium text-emerald-700 dark:text-emerald-300">
                  Listening for nearby Beamshare senders…
                </p>
              </div>
            )}

            <div className="mt-4 flex flex-wrap items-center gap-2 border-t border-slate-100 pt-3.5 text-xs text-slate-500 dark:border-slate-800 dark:text-slate-400">
              <FolderOpen className="h-3.5 w-3.5" />
              <span className="truncate font-mono">{status.download_dir}</span>
              <span className="ml-auto inline-flex items-center gap-1 font-semibold text-emerald-600 dark:text-emerald-400">
                <ShieldCheck className="h-3.5 w-3.5" />
                Approval required
              </span>
            </div>
          </motion.section>

          {/* Animated Incoming Connection Requests (NEVER auto-accepted!) */}
          <AnimatePresence>
            {pendingRequests.map((req) => (
              <motion.section
                key={req.request_id}
                layout
                initial={{ opacity: 0, y: 22, scale: 0.95 }}
                animate={{ opacity: 1, y: 0, scale: 1 }}
                exit={{ opacity: 0, y: -12, scale: 0.96 }}
                transition={{ type: "spring", stiffness: 280, damping: 24 }}
                className="relative overflow-hidden rounded-3xl border-2 border-cyan-400 bg-white p-6 shadow-xl shadow-cyan-500/15 dark:border-sky-400 dark:bg-slate-900"
              >
                <div className="pointer-events-none absolute -right-12 -top-12 h-32 w-32 rounded-full bg-cyan-400/15 blur-2xl" />
                <div className="relative mb-4 flex items-center gap-4">
                  <div className="relative flex h-14 w-14 shrink-0 items-center justify-center">
                    <span className="animate-pulse-ring absolute inset-0 rounded-full bg-cyan-400/35" />
                    <motion.div
                      animate={{ scale: [1, 1.08, 1] }}
                      transition={{ duration: 2, repeat: Infinity, ease: "easeInOut" }}
                      className="relative flex h-12 w-12 items-center justify-center rounded-full bg-gradient-to-br from-blue-600 to-cyan-500 text-white shadow-lg shadow-blue-500/30"
                    >
                      <DeviceGlyph platform={req.sender_platform} className="h-6 w-6" />
                    </motion.div>
                  </div>
                  <div className="min-w-0 flex-1">
                    <p className="text-xs font-bold uppercase tracking-wide text-blue-600 dark:text-sky-400">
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

                <div className="relative mb-5 max-h-40 space-y-1.5 overflow-y-auto rounded-2xl bg-slate-50 p-3 dark:bg-slate-800/60">
                  {req.files.map((f) => (
                    <div key={f.id} className="flex items-center justify-between gap-2 text-xs">
                      <span className="flex min-w-0 items-center gap-1.5 font-medium text-slate-800 dark:text-slate-200">
                        <FileIcon className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                        <span className="truncate">{f.rel_path}</span>
                      </span>
                      <span className="shrink-0 font-mono text-slate-500">
                        {formatBytes(f.size)}
                      </span>
                    </div>
                  ))}
                </div>

                <div className="relative grid grid-cols-2 gap-3">
                  <motion.button
                    whileHover={{ scale: 1.02 }}
                    whileTap={{ scale: 0.95 }}
                    type="button"
                    onClick={() => onRespond(req.request_id, false)}
                    className="inline-flex items-center justify-center gap-1.5 rounded-full border border-rose-200 bg-rose-50 py-3 text-sm font-bold text-rose-600 transition hover:bg-rose-100 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-400"
                  >
                    <X className="h-4 w-4" />
                    Reject
                  </motion.button>
                  <motion.button
                    whileHover={{ scale: 1.02 }}
                    whileTap={{ scale: 0.95 }}
                    type="button"
                    onClick={() => onRespond(req.request_id, true)}
                    className="inline-flex items-center justify-center gap-1.5 rounded-full bg-gradient-to-r from-emerald-500 to-teal-500 py-3 text-sm font-bold text-white shadow-lg shadow-emerald-600/25 transition hover:brightness-105"
                  >
                    <Check className="h-4 w-4" />
                    Accept
                  </motion.button>
                </div>
              </motion.section>
            ))}
          </AnimatePresence>

          {/* Active Receive or Completion Ring (keyed by transfer_id so ring never resets!) */}
          <AnimatePresence mode="wait">
            {displayTransfer && (
              <motion.section
                key={`recv-${displayTransfer.transfer_id}`}
                initial={{ opacity: 0, scale: 0.96 }}
                animate={{ opacity: 1, scale: 1 }}
                exit={{ opacity: 0, scale: 0.96 }}
                className={`flex flex-col items-center rounded-3xl border bg-white px-6 py-8 text-center shadow-sm transition-colors duration-500 dark:bg-slate-900 ${
                  isCompleted
                    ? "border-emerald-200 dark:border-emerald-500/35"
                    : "border-slate-200 dark:border-slate-800"
                }`}
              >
                <TransferProgressRing
                  percent={pct}
                  platform="phone"
                  completed={isCompleted}
                  tone="emerald"
                />

                {isCompleted ? (
                  <motion.div
                    initial={{ opacity: 0, y: 8 }}
                    animate={{ opacity: 1, y: 0 }}
                    className="mt-4 flex flex-col items-center"
                  >
                    <h3 className="text-xl font-extrabold text-emerald-600 dark:text-emerald-400">
                      File Received Successfully
                    </h3>
                    <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                      From <strong className="text-slate-800 dark:text-slate-200">{displayTransfer.peer_name}</strong> ·{" "}
                      {displayTransfer.files.length} file
                      {displayTransfer.files.length === 1 ? "" : "s"} ({formatBytes(bytesTotal)}) · SHA-256 verified
                    </p>
                    <motion.button
                      whileTap={{ scale: 0.96 }}
                      type="button"
                      onClick={onDismissCompleted}
                      className="mt-5 rounded-full bg-emerald-600 px-6 py-2.5 text-sm font-bold text-white hover:bg-emerald-700"
                    >
                      Done
                    </motion.button>
                  </motion.div>
                ) : (
                  <div className="mt-3 w-full max-w-md">
                    <span className="mb-2 inline-flex items-center gap-1.5 rounded-full border border-emerald-200 bg-emerald-50 px-3 py-1 text-[11px] font-bold text-emerald-700 dark:border-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300">
                      <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                      Receiving from {displayTransfer.peer_name}
                    </span>
                    <h3 className="truncate text-lg font-bold text-slate-900 dark:text-white">
                      {displayTransfer.current_file}
                    </h3>

                    <div className="mt-4 grid grid-cols-3 gap-2.5 rounded-2xl bg-slate-50 p-3.5 text-center dark:bg-slate-800/70">
                      <div>
                        <p className="text-[10px] font-bold uppercase tracking-wide text-slate-400">
                          Speed
                        </p>
                        <p className="mt-0.5 font-mono text-xs font-bold text-slate-900 dark:text-white">
                          {formatSpeed(displayTransfer.speed_bps)}
                        </p>
                      </div>
                      <div>
                        <p className="text-[10px] font-bold uppercase tracking-wide text-slate-400">
                          Received
                        </p>
                        <p className="mt-0.5 font-mono text-xs font-bold text-slate-900 dark:text-white">
                          {formatBytes(bytesDone)}
                        </p>
                      </div>
                      <div>
                        <p className="text-[10px] font-bold uppercase tracking-wide text-slate-400">
                          Remaining
                        </p>
                        <p className="mt-0.5 font-mono text-xs font-bold text-slate-900 dark:text-white">
                          {formatBytes(remainingBytes)}
                        </p>
                      </div>
                    </div>
                    {etaText && (
                      <p className="mt-2 font-mono text-xs text-slate-500 dark:text-slate-400">
                        Estimated time left: {etaText}
                      </p>
                    )}

                    <motion.button
                      whileHover={{ scale: 1.03 }}
                      whileTap={{ scale: 0.96 }}
                      type="button"
                      onClick={() => onCancel(displayTransfer.transfer_id)}
                      className="mt-5 inline-flex items-center gap-1.5 rounded-full border border-rose-200 bg-rose-50 px-5 py-2.5 text-sm font-semibold text-rose-600 transition hover:bg-rose-100 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-400"
                    >
                      <X className="h-4 w-4" />
                      Cancel
                    </motion.button>
                  </div>
                )}
              </motion.section>
            )}
          </AnimatePresence>
        </div>

        {/* Recent Received History */}
        {recentReceives.length > 0 && (
          <section
            className={`rounded-3xl border border-slate-200 bg-white p-5 shadow-sm dark:border-slate-800 dark:bg-slate-900 ${
              isDesktop ? "lg:col-span-5" : ""
            }`}
          >
            <h3 className="mb-3 text-sm font-bold text-slate-900 dark:text-white">
              Recent Received
            </h3>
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
                      {tr.state === "completed"
                        ? "Saved & SHA-256 verified"
                        : tr.error || tr.state}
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
