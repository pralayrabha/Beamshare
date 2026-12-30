import { useEffect, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import {
  AlertCircle,
  ArrowLeft,
  File as FileIcon,
  FolderPlus,
  Plus,
  Radar,
  Trash2,
  X,
} from "lucide-react";
import { formatBytes, formatEta, formatSpeed, isAndroidRuntime } from "../api/beamshare";
import type { DiscoveredDevice, SelectedFile, TransferSnapshot } from "../types";
import {
  ConnectionWaveStage,
  RadarDiscoveryStage,
  TransferProgressRing,
} from "./BeamAnimations";

type SendStep =
  | "select"
  | "discover"
  | "connecting"
  | "waiting"
  | "transferring"
  | "completed"
  | "cancelled"
  | "error";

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
  const [selectedDevice, setSelectedDevice] = useState<DiscoveredDevice | null>(null);
  const [manualOpen, setManualOpen] = useState(false);
  const [manualAddr, setManualAddr] = useState("");
  const [manualErr, setManualErr] = useState("");

  const totalBytes = files.reduce((acc, f) => acc + f.size, 0);
  const isAndroid = isAndroidRuntime();

  useEffect(() => {
    if (errorMessage) {
      setSelectedDevice(null);
    }
  }, [errorMessage]);

  let step: SendStep = "select";
  if (activeTransfer) {
    if (activeTransfer.state === "completed") step = "completed";
    else if (activeTransfer.state === "cancelled" || activeTransfer.state === "rejected")
      step = "cancelled";
    else if (activeTransfer.state === "failed") step = "error";
    else if (activeTransfer.state === "transferring") step = "transferring";
    else if (activeTransfer.state === "waiting_approval") step = "waiting";
    else step = "connecting";
  } else if (errorMessage) {
    step = "error";
  } else if (selectedDevice) {
    step = "connecting";
  } else if (discovering) {
    step = "discover";
  }

  function handleSelectDevice(dev: DiscoveredDevice) {
    setSelectedDevice(dev);
    onConnectAndSend(dev);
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
    try {
      const dev = await onAddManual(ip, port);
      setManualAddr("");
      setManualOpen(false);
      handleSelectDevice(dev);
    } catch (err) {
      setManualErr(err instanceof Error ? err.message : String(err));
    }
  }

  const bytesDone = activeTransfer?.bytes_transferred ?? 0;
  const bytesTotal = activeTransfer?.total_bytes ?? 0;
  const remainingBytes = Math.max(0, bytesTotal - bytesDone);
  const pct =
    bytesTotal > 0 ? Math.min(100, (bytesDone / bytesTotal) * 100) : activeTransfer?.state === "completed" ? 100 : 0;

  const peerName = activeTransfer?.peer_name || selectedDevice?.device_name || "Receiver";
  const peerPlatform = selectedDevice?.platform || "phone";
  const senderPlatform = isAndroid ? "android" : "laptop";
  const etaText =
    activeTransfer && remainingBytes > 0
      ? formatEta(remainingBytes, activeTransfer.speed_bps)
      : "";

  // Group transferring and completed under one AnimatePresence key so the circular ring glides straight to 100%
  // without resetting or remounting!
  const panelKey =
    step === "transferring" || step === "completed"
      ? `transfer-${activeTransfer?.transfer_id || "active"}`
      : step === "connecting" || step === "waiting"
        ? "handshake"
        : step;

  return (
    <div className="space-y-5">
      {/* Header row */}
      <div className="flex items-center justify-between">
        <button
          type="button"
          onClick={() => {
            if (step === "connecting" || step === "waiting" || step === "transferring") {
              onCancel();
            }
            setSelectedDevice(null);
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
              : step === "connecting"
                ? "Step 3 · Connecting"
                : step === "waiting"
                  ? "Step 3 · Waiting for Acceptance"
                  : step === "transferring"
                    ? "Transferring (TLS 1.3)"
                    : step === "completed"
                      ? "Completed"
                      : "Transfer Stopped"}
        </span>
      </div>

      <AnimatePresence mode="wait">
        {/* STEP 1: Selected Files Screen */}
        {step === "select" && (
          <motion.section
            key="select"
            initial={{ opacity: 0, y: 14 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -10 }}
            transition={{ duration: 0.24, ease: [0.22, 1, 0.36, 1] }}
            className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900"
          >
            <div className="mb-5 flex flex-wrap items-start justify-between gap-3">
              <div>
                <h2 className="text-xl font-bold text-slate-900 dark:text-white">
                  {files.length === 0
                    ? "Choose files to send"
                    : `${files.length} file${files.length === 1 ? "" : "s"} selected`}
                </h2>
                <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
                  Total size:{" "}
                  <span className="font-semibold text-slate-900 dark:text-white">
                    {formatBytes(totalBytes)}
                  </span>
                </p>
              </div>
              <div className="flex gap-2">
                <motion.button
                  whileTap={{ scale: 0.96 }}
                  type="button"
                  onClick={onPickFiles}
                  className="inline-flex items-center gap-1.5 rounded-full bg-slate-100 px-3.5 py-2 text-xs font-semibold text-slate-800 transition hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
                >
                  <Plus className="h-4 w-4" />
                  Add Files
                </motion.button>
                {!isAndroid && (
                  <motion.button
                    whileTap={{ scale: 0.96 }}
                    type="button"
                    onClick={onPickFolder}
                    className="inline-flex items-center gap-1.5 rounded-full bg-slate-100 px-3.5 py-2 text-xs font-semibold text-slate-800 transition hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
                  >
                    <FolderPlus className="h-4 w-4" />
                    Folder
                  </motion.button>
                )}
              </div>
            </div>

            {files.length === 0 ? (
              <motion.button
                whileHover={{ scale: 1.005 }}
                whileTap={{ scale: 0.99 }}
                type="button"
                onClick={onPickFiles}
                className="flex w-full flex-col items-center justify-center rounded-2xl border-2 border-dashed border-slate-200 bg-slate-50 px-6 py-12 text-center transition hover:border-blue-400 hover:bg-blue-50/40 dark:border-slate-700 dark:bg-slate-800/50 dark:hover:border-sky-500"
              >
                <div className="mb-3 flex h-14 w-14 items-center justify-center rounded-2xl bg-gradient-to-br from-blue-50 to-cyan-50 text-blue-600 dark:from-blue-500/15 dark:to-cyan-500/15 dark:text-sky-400">
                  <Plus className="h-7 w-7" />
                </div>
                <p className="text-base font-semibold text-slate-900 dark:text-white">
                  Tap to select one or multiple files
                </p>
                <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                  Direct encrypted TCP transfer · No cloud · No size limit
                </p>
              </motion.button>
            ) : (
              <>
                <div className={`${isAndroid ? "max-h-72" : "max-h-[56vh]"} space-y-2 overflow-y-auto pr-1`}>
                  <AnimatePresence>
                    {files.map((f) => (
                      <motion.div
                        key={f.id}
                        layout
                        initial={{ opacity: 0, x: -10 }}
                        animate={{ opacity: 1, x: 0 }}
                        exit={{ opacity: 0, x: 16, height: 0 }}
                        transition={{ duration: 0.18 }}
                        className="flex items-center gap-3 rounded-2xl border border-slate-200/80 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-800/70"
                      >
                        <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-white text-blue-600 shadow-xs dark:bg-slate-900 dark:text-sky-400">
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
                      </motion.div>
                    ))}
                  </AnimatePresence>
                </div>

                <div className="mt-6 flex flex-wrap items-center justify-between gap-3 border-t border-slate-100 pt-5 dark:border-slate-800">
                  <div className="text-xs text-slate-500 dark:text-slate-400">
                    Ready to discover nearby receivers
                  </div>
                  <motion.button
                    whileHover={{ scale: 1.02 }}
                    whileTap={{ scale: 0.97 }}
                    type="button"
                    onClick={() => setDiscovering(true)}
                    className="inline-flex items-center gap-2 rounded-full bg-gradient-to-r from-blue-600 to-cyan-500 px-6 py-3 text-sm font-bold text-white shadow-lg shadow-blue-600/25 transition hover:brightness-105"
                  >
                    <Radar className="h-4 w-4" />
                    Connect to Receiver
                  </motion.button>
                </div>
              </>
            )}
          </motion.section>
        )}

        {/* STEP 2: Radar Device Discovery */}
        {step === "discover" && (
          <motion.section
            key="discover"
            initial={{ opacity: 0, scale: 0.97, y: 12 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.97, y: -8 }}
            transition={{ duration: 0.28, ease: [0.22, 1, 0.36, 1] }}
            className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900"
          >
            <div className="flex items-start justify-between gap-3">
              <div>
                <h2 className="text-xl font-bold text-slate-900 dark:text-white">
                  {manualOpen ? "Connect manually" : "Looking for nearby devices…"}
                </h2>
                <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
                  Sending {files.length} file{files.length === 1 ? "" : "s"} ({formatBytes(totalBytes)})
                </p>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                {manualOpen && (
                  <motion.button
                    whileTap={{ scale: 0.95 }}
                    type="button"
                    onClick={() => {
                      setManualErr("");
                      setManualOpen(false);
                    }}
                    className="inline-flex items-center gap-1 rounded-full bg-blue-50 px-3 py-1.5 text-xs font-semibold text-blue-600 transition hover:bg-blue-100 dark:bg-blue-500/15 dark:text-sky-400 dark:hover:bg-blue-500/25"
                  >
                    <Radar className="h-3.5 w-3.5" />
                    Auto
                  </motion.button>
                )}
                <motion.button
                  whileTap={{ scale: 0.95 }}
                  type="button"
                  onClick={() => {
                    setSelectedDevice(null);
                    setManualOpen(false);
                    setDiscovering(false);
                  }}
                  className="inline-flex items-center gap-1 rounded-full border border-slate-200 px-3 py-1.5 text-xs font-semibold text-slate-600 transition hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                >
                  <X className="h-3.5 w-3.5" />
                  Cancel
                </motion.button>
              </div>
            </div>

            {!manualOpen ? (
              <>
                <RadarDiscoveryStage
                  devices={devices}
                  selectedDeviceId={null}
                  onSelectDevice={handleSelectDevice}
                  compact={isAndroid}
                />

                <div className="mt-6 border-t border-slate-100 pt-4 text-center dark:border-slate-800">
                  <button
                    type="button"
                    onClick={() => {
                      setManualErr("");
                      setManualOpen(true);
                    }}
                    className="text-xs font-semibold text-blue-600 hover:underline dark:text-sky-400"
                  >
                    Connect manually
                  </button>
                </div>
              </>
            ) : (
              <form onSubmit={handleManualSubmit} className="mt-6 space-y-3 border-t border-slate-100 pt-5 dark:border-slate-800">
                <div>
                  <label className="mb-1.5 block text-xs font-semibold text-slate-600 dark:text-slate-300">
                    Receiver IP &amp; Port
                  </label>
                  <input
                    type="text"
                    placeholder="e.g. 192.168.43.1:47700"
                    value={manualAddr}
                    onChange={(e) => setManualAddr(e.target.value)}
                    className="w-full rounded-2xl border border-slate-200 bg-slate-50 px-4 py-2.5 font-mono text-sm text-slate-900 outline-none focus:border-blue-500 focus:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-white"
                  />
                </div>
                {manualErr && <p className="text-xs font-medium text-rose-500">{manualErr}</p>}
                <button
                  type="submit"
                  className="w-full rounded-full bg-blue-600 px-5 py-2.5 text-sm font-bold text-white shadow-sm transition hover:bg-blue-700"
                >
                  Connect
                </button>
              </form>
            )}
          </motion.section>
        )}

        {/* STEP 3: Connection Wave (Connecting / Waiting for Acceptance) */}
        {(step === "connecting" || step === "waiting") && (
          <motion.section
            key={panelKey}
            initial={{ opacity: 0, scale: 0.96, y: 12 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.97, y: -10 }}
            transition={{ duration: 0.28, ease: [0.22, 1, 0.36, 1] }}
            className="flex flex-col items-center rounded-3xl border border-slate-200 bg-white px-6 py-10 text-center shadow-sm dark:border-slate-800 dark:bg-slate-900"
          >
            <ConnectionWaveStage
              senderPlatform={senderPlatform}
              receiverName={peerName}
              receiverPlatform={peerPlatform}
              phase={step === "waiting" ? "waiting_approval" : "connecting"}
            />

            <h2 className="mt-6 text-xl font-bold text-slate-900 dark:text-white">
              {step === "waiting"
                ? `Waiting for ${peerName}`
                : `Connecting to ${peerName}…`}
            </h2>
            <p className="mt-1.5 max-w-sm text-sm text-slate-500 dark:text-slate-400">
              {statusMessage ||
                (step === "waiting"
                  ? "A secure TLS request was sent. Transfer starts only after they tap Accept."
                  : "Establishing an encrypted peer-to-peer connection…")}
            </p>

            <motion.button
              whileHover={{ scale: 1.03 }}
              whileTap={{ scale: 0.96 }}
              type="button"
              onClick={() => {
                setSelectedDevice(null);
                onCancel();
              }}
              className="mt-7 inline-flex items-center gap-1.5 rounded-full border border-rose-200 bg-rose-50 px-5 py-2.5 text-sm font-semibold text-rose-600 transition hover:bg-rose-100 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-400"
            >
              <X className="h-4 w-4" />
              Cancel Request
            </motion.button>
          </motion.section>
        )}

        {/* STEP 4 & 5: Circular SVG Progress Ring -> Success Checkmark & Particle Burst */}
        {(step === "transferring" || step === "completed") && activeTransfer && (
          <motion.section
            key={panelKey}
            initial={{ opacity: 0, scale: 0.96 }}
            animate={{ opacity: 1, scale: 1 }}
            exit={{ opacity: 0, scale: 0.97 }}
            transition={{ duration: 0.28, ease: [0.22, 1, 0.36, 1] }}
            className={`flex flex-col items-center rounded-3xl border bg-white px-6 py-8 text-center shadow-sm transition-colors duration-500 dark:bg-slate-900 ${
              step === "completed"
                ? "border-emerald-200 dark:border-emerald-500/35"
                : "border-slate-200 dark:border-slate-800"
            }`}
          >
            <TransferProgressRing
              percent={pct}
              platform={peerPlatform}
              completed={step === "completed"}
              tone="blue"
            />

            <AnimatePresence mode="wait">
              {step === "completed" ? (
                <motion.div
                  key="sent-done"
                  initial={{ opacity: 0, y: 10 }}
                  animate={{ opacity: 1, y: 0 }}
                  transition={{ delay: 0.15 }}
                  className="mt-4 flex flex-col items-center"
                >
                  <h2 className="text-2xl font-extrabold tracking-tight text-emerald-600 dark:text-emerald-400">
                    File Sent Successfully
                  </h2>
                  <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                    Sent to <strong className="text-slate-800 dark:text-slate-200">{peerName}</strong> ·{" "}
                    {activeTransfer.files.length} file{activeTransfer.files.length === 1 ? "" : "s"} (
                    {formatBytes(bytesTotal)}) · SHA-256 verified
                  </p>
                  <div className="mt-6 flex flex-wrap justify-center gap-3">
                    <motion.button
                      whileHover={{ scale: 1.03 }}
                      whileTap={{ scale: 0.96 }}
                      type="button"
                      onClick={() => {
                        setDiscovering(false);
                        setSelectedDevice(null);
                        onReset(false);
                      }}
                      className="rounded-full bg-gradient-to-r from-blue-600 to-cyan-500 px-6 py-2.5 text-sm font-bold text-white shadow-md shadow-blue-600/20"
                    >
                      Send More Files
                    </motion.button>
                    <motion.button
                      whileTap={{ scale: 0.96 }}
                      type="button"
                      onClick={() => {
                        setSelectedDevice(null);
                        onBack();
                      }}
                      className="rounded-full border border-slate-200 px-5 py-2.5 text-sm font-semibold text-slate-700 transition hover:bg-slate-100 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                    >
                      Done
                    </motion.button>
                  </div>
                </motion.div>
              ) : (
                <motion.div
                  key="sending-live"
                  initial={{ opacity: 0, y: 8 }}
                  animate={{ opacity: 1, y: 0 }}
                  exit={{ opacity: 0, y: -6 }}
                  className="mt-3 w-full max-w-md"
                >
                  <span className="mb-2 inline-flex items-center gap-1.5 rounded-full border border-emerald-200 bg-emerald-50 px-3 py-1 text-[11px] font-bold text-emerald-700 dark:border-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300">
                    <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                    Connected to {peerName}
                  </span>
                  <h2 className="truncate text-lg font-bold text-slate-900 dark:text-white">
                    {activeTransfer.current_file || "Preparing files…"}
                  </h2>

                  <div className="mt-4 grid grid-cols-3 gap-2.5 rounded-2xl bg-slate-50 p-3.5 text-center dark:bg-slate-800/70">
                    <div>
                      <p className="text-[10px] font-bold uppercase tracking-wide text-slate-400">
                        Speed
                      </p>
                      <p className="mt-0.5 font-mono text-xs font-bold text-slate-900 dark:text-white">
                        {formatSpeed(activeTransfer.speed_bps)}
                      </p>
                    </div>
                    <div>
                      <p className="text-[10px] font-bold uppercase tracking-wide text-slate-400">
                        Transferred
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
                    onClick={() => {
                      setSelectedDevice(null);
                      onCancel();
                    }}
                    className="mt-6 inline-flex items-center gap-1.5 rounded-full border border-rose-200 bg-rose-50 px-5 py-2.5 text-sm font-semibold text-rose-600 transition hover:bg-rose-100 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-400"
                  >
                    <X className="h-4 w-4" />
                    Cancel
                  </motion.button>
                </motion.div>
              )}
            </AnimatePresence>
          </motion.section>
        )}

        {/* CANCELLED / ERROR */}
        {(step === "cancelled" || step === "error") && (
          <motion.section
            key="stopped"
            initial={{ opacity: 0, scale: 0.96 }}
            animate={{ opacity: 1, scale: 1 }}
            exit={{ opacity: 0 }}
            className="flex flex-col items-center rounded-3xl border border-rose-200 bg-white px-6 py-10 text-center shadow-sm dark:border-rose-500/30 dark:bg-slate-900"
          >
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
              <motion.button
                whileTap={{ scale: 0.96 }}
                type="button"
                onClick={() => {
                  setSelectedDevice(null);
                  onReset(true);
                  setDiscovering(true);
                }}
                className="rounded-full bg-blue-600 px-5 py-2.5 text-sm font-semibold text-white hover:bg-blue-700"
              >
                Try Again
              </motion.button>
              <motion.button
                whileTap={{ scale: 0.96 }}
                type="button"
                onClick={() => {
                  setSelectedDevice(null);
                  setDiscovering(false);
                  onReset(false);
                }}
                className="rounded-full border border-slate-200 px-5 py-2.5 text-sm font-semibold text-slate-700 dark:border-slate-700 dark:text-slate-200"
              >
                Back to Files
              </motion.button>
            </div>
          </motion.section>
        )}
      </AnimatePresence>
    </div>
  );
}
