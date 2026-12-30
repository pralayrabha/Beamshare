import { useCallback, useEffect, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import {
  ArrowDownLeft,
  ArrowUpRight,
  Clock,
  EyeOff,
  FolderSearch,
  Home,
  Menu,
  MessageSquare,
  Radio,
  Settings as SettingsIcon,
  ShieldCheck,
  X,
} from "lucide-react";
import {
  addManualDevice,
  cancelTransfer,
  getFileServerStatus,
  getStatus,
  isAndroidRuntime,
  isTauriRuntime,
  listDevices,
  listPendingRequests,
  listTransfers,
  openExternalUrl,
  pickFiles,
  pushOsNotification,
  respondToRequest,
  sendFiles,
  setVisibility,
  subscribeEvents,
  updateSettings,
} from "./api/beamshare";
import { AndroidFileAccessScreen } from "./components/AndroidFileAccessScreen";
import { HistoryScreen } from "./components/HistoryScreen";
import { Logo } from "./components/Logo";
import { MainScreen } from "./components/MainScreen";
import { PrivacyPolicyScreen } from "./components/PrivacyPolicyScreen";
import { ReceiveScreen } from "./components/ReceiveScreen";
import { SendScreen } from "./components/SendScreen";
import { SettingsModal } from "./components/SettingsModal";
import { ToastStack, type ToastItem } from "./components/Toast";
import type {
  DiscoveredDevice,
  EngineStatus,
  IncomingRequestNotice,
  SelectedFile,
  SharedHistoryItem,
  ThemeMode,
  TransferSnapshot,
} from "./types";

type Screen = "main" | "send" | "receive" | "history" | "explorer" | "privacy";

const HISTORY_STORAGE_KEY = "beamshare.history.v1";
const MAX_HISTORY_ITEMS = 500;

function applyTheme(mode: ThemeMode) {
  const root = document.documentElement;
  const prefersDark = window.matchMedia?.("(prefers-color-scheme: dark)").matches;
  const dark = mode === "dark" || (mode === "system" && prefersDark);
  root.classList.toggle("dark", dark);
}

const VALID_HISTORY_ACTIONS = new Set([
  "send",
  "receive",
  "stream",
  "download",
  "upload",
  "move",
  "copy",
]);

function loadHistory(): SharedHistoryItem[] {
  try {
    const raw = window.localStorage.getItem(HISTORY_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (i): i is SharedHistoryItem =>
        i &&
        typeof i.id === "string" &&
        typeof i.file_name === "string" &&
        VALID_HISTORY_ACTIONS.has(i.direction)
    );
  } catch {
    return [];
  }
}

function mergeCompletedTransfers(
  existing: SharedHistoryItem[],
  incoming: TransferSnapshot[]
): SharedHistoryItem[] {
  const completed = incoming.filter((t) => t.state === "completed");
  if (completed.length === 0) return existing;

  const seen = new Set(existing.map((item) => item.id));
  const additions: SharedHistoryItem[] = [];

  for (const t of completed) {
    for (const f of t.files) {
      if (f.state !== "completed") continue;
      const id = `${t.transfer_id}:${f.file_id}`;
      if (seen.has(id)) continue;
      seen.add(id);
      additions.push({
        id,
        transfer_id: t.transfer_id,
        direction: t.direction,
        peer_name: t.peer_name,
        file_name: f.name,
        size: f.size,
        sha256_verified: Boolean(f.sha256_verified),
        saved_path: f.saved_path ?? null,
        completed_at_ms: t.updated_at_ms || t.created_at_ms || Date.now(),
      });
    }
  }

  if (additions.length === 0) return existing;
  return [...additions, ...existing]
    .sort((a, b) => b.completed_at_ms - a.completed_at_ms)
    .slice(0, MAX_HISTORY_ITEMS);
}

export function App() {
  const [screen, setScreen] = useState<Screen>("main");
  const [menuOpen, setMenuOpen] = useState(false);
  const [fileServerRunning, setFileServerRunning] = useState(false);
  const [status, setStatus] = useState<EngineStatus | null>(null);
  const [devices, setDevices] = useState<DiscoveredDevice[]>([]);
  const [selectedFiles, setSelectedFiles] = useState<SelectedFile[]>([]);
  const [pendingRequests, setPendingRequests] = useState<IncomingRequestNotice[]>([]);
  const [transfers, setTransfers] = useState<TransferSnapshot[]>([]);
  const [history, setHistory] = useState<SharedHistoryItem[]>(() => loadHistory());
  const [activeSendId, setActiveSendId] = useState<string | null>(null);
  const [completedReceiveId, setCompletedReceiveId] = useState<string | null>(null);
  const [sendStatusMsg, setSendStatusMsg] = useState("");
  const [sendError, setSendError] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [toasts, setToasts] = useState<ToastItem[]>([]);

  const clearSendState = useCallback(() => {
    setSelectedFiles([]);
    setActiveSendId(null);
    setSendStatusMsg("");
    setSendError(null);
  }, []);

  const recordHistory = useCallback(
    (entries: Omit<SharedHistoryItem, "id" | "completed_at_ms">[]) => {
      if (entries.length === 0) return;
      const now = Date.now();
      const additions: SharedHistoryItem[] = entries.map((e, idx) => ({
        ...e,
        id: `${e.direction}-${e.transfer_id}-${now}-${idx}`,
        completed_at_ms: now + idx,
      }));
      setHistory((prev) =>
        [...additions, ...prev]
          .sort((a, b) => b.completed_at_ms - a.completed_at_ms)
          .slice(0, MAX_HISTORY_ITEMS)
      );
    },
    []
  );

  const navigate = useCallback(
    (next: Screen) => {
      if (screen === "send" && next !== "send") {
        clearSendState();
      } else if (next === "send") {
        clearSendState();
      }
      if (screen === "receive" && next !== "receive") {
        setCompletedReceiveId(null);
      }
      setMenuOpen(false);
      setScreen(next);
    },
    [screen, clearSendState]
  );

  // Persist history to localStorage (only completed shared files & explorer actions are added).
  useEffect(() => {
    try {
      window.localStorage.setItem(HISTORY_STORAGE_KEY, JSON.stringify(history));
    } catch {
      // Ignore storage quota errors gracefully.
    }
  }, [history]);

  // Close drawer with Escape key.
  useEffect(() => {
    if (!menuOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [menuOpen]);

  const pushToast = useCallback(
    (title: string, body?: string, level: ToastItem["level"] = "info") => {
      const id = Date.now() + Math.floor(Math.random() * 1000);
      setToasts((prev) => [{ id, title, body, level }, ...prev].slice(0, 3));
      setTimeout(() => {
        setToasts((prev) => prev.filter((t) => t.id !== id));
      }, level === "error" ? 9000 : 4000);
    },
    []
  );

  const refreshAll = useCallback(async () => {
    const [st, devs, reqs, trs, fsStatus] = await Promise.all([
      getStatus(),
      listDevices(),
      listPendingRequests(),
      listTransfers(),
      getFileServerStatus().catch(() => null),
    ]);
    setStatus(st);
    applyTheme(st.theme);
    setDevices(devs);
    setPendingRequests(reqs);
    setTransfers(trs);
    setHistory((prev) => mergeCompletedTransfers(prev, trs));
    if (fsStatus) setFileServerRunning(fsStatus.running);
  }, []);

  useEffect(() => {
    refreshAll().catch(() => {});
    let unsub: (() => void) | undefined;
    subscribeEvents((ev) => {
      switch (ev.type) {
        case "devices_updated":
          setDevices(ev.devices);
          break;
        case "visibility_changed":
          setStatus((prev) => (prev ? { ...prev, visibility_enabled: ev.enabled } : prev));
          break;
        case "incoming_request":
          setPendingRequests((prev) => {
            if (prev.some((r) => r.request_id === ev.request.request_id)) return prev;
            return [ev.request, ...prev];
          });
          setCompletedReceiveId(null);
          setScreen("receive");
          pushToast(
            `Incoming request from ${ev.request.sender_name}`,
            `${ev.request.files.length} file(s)`,
            "info"
          );
          break;
        case "incoming_request_cleared":
          setPendingRequests((prev) => prev.filter((r) => r.request_id !== ev.request_id));
          break;
        case "sender_status":
          setSendStatusMsg(ev.message);
          break;
        case "transfer_progress":
          setTransfers((prev) => {
            const exists = prev.some((t) => t.transfer_id === ev.transfer.transfer_id);
            if (exists) {
              return prev.map((t) => (t.transfer_id === ev.transfer.transfer_id ? ev.transfer : t));
            }
            return [ev.transfer, ...prev];
          });
          break;
        case "transfer_completed":
          setTransfers((prev) => {
            const exists = prev.some((t) => t.transfer_id === ev.transfer.transfer_id);
            return exists
              ? prev.map((t) => (t.transfer_id === ev.transfer.transfer_id ? ev.transfer : t))
              : [ev.transfer, ...prev];
          });
          if (ev.transfer.direction === "receive") {
            setCompletedReceiveId(ev.transfer.transfer_id);
          }
          setHistory((prev) => mergeCompletedTransfers(prev, [ev.transfer]));
          pushToast(
            ev.transfer.direction === "receive" ? "Files received!" : "Files sent!",
            `${ev.transfer.files.length} file(s) verified with SHA-256`,
            "success"
          );
          break;
        case "transfer_cancelled":
          pushToast("Transfer cancelled", `${ev.peer_name}: ${ev.reason}`, "warning");
          break;
        case "transfer_failed":
          pushToast("Transfer interrupted", ev.error, "error");
          break;
        case "notification":
          pushOsNotification(ev.title, ev.body);
          break;
      }
    }).then((fn) => {
      unsub = fn;
    });
    return () => {
      if (unsub) unsub();
    };
  }, [pushToast, refreshAll]);

  async function handleToggleVisibility() {
    if (!status) return;
    const next = await setVisibility(!status.visibility_enabled);
    setStatus({ ...status, visibility_enabled: next });
    pushToast(next ? "Device is now visible" : "Device hidden", undefined, next ? "success" : "info");
  }

  async function handlePick(directory: boolean) {
    try {
      const picked = await pickFiles(directory);
      if (picked.length > 0) {
        setSelectedFiles((prev) => {
          const seen = new Set(prev.map((p) => p.disk_path + "|" + p.rel_path));
          return [...prev, ...picked.filter((f) => !seen.has(f.disk_path + "|" + f.rel_path))];
        });
      }
    } catch (e) {
      pushToast("Could not select files", String(e), "error");
    }
  }

  async function handleConnectAndSend(device: DiscoveredDevice) {
    setSendError(null);
    setSendStatusMsg(`Connecting securely to ${device.device_name}…`);
    try {
      const tid = await sendFiles(device, selectedFiles);
      setActiveSendId(tid);
    } catch (e) {
      setSendError(e instanceof Error ? e.message : String(e));
    }
  }

  async function handleCancelActiveSend() {
    if (activeSendId) {
      await cancelTransfer(activeSendId);
    }
  }

  async function handleRespond(requestId: string, accept: boolean) {
    try {
      await respondToRequest(requestId, accept);
      setPendingRequests((prev) => prev.filter((r) => r.request_id !== requestId));
    } catch (e) {
      pushToast("Request expired", String(e), "warning");
    }
  }

  async function handleSaveSettings(patch: {
    device_name: string;
    download_dir: string;
    theme: ThemeMode;
  }) {
    const next = await updateSettings(patch);
    setStatus(next);
    applyTheme(next.theme);
    pushToast("Settings saved", undefined, "success");
  }

  const activeSendTransfer =
    activeSendId ? transfers.find((t) => t.transfer_id === activeSendId) || null : null;
  const activeReceive =
    transfers.find((t) => t.direction === "receive" && t.state === "transferring") || null;
  const completedReceive =
    !activeReceive && completedReceiveId
      ? transfers.find((t) => t.transfer_id === completedReceiveId && t.state === "completed") || null
      : null;
  const recentReceives = transfers.filter(
    (t) => t.direction === "receive" && t.state !== "transferring"
  );

  const isAndroid = isAndroidRuntime();

  return (
    <div className="min-h-screen bg-slate-50 text-slate-900 transition-colors dark:bg-slate-950 dark:text-white">
      <div
        className={
          isAndroid
            ? "mx-auto max-w-2xl px-4 pb-6"
            : "mx-auto w-full max-w-[1440px] px-6 py-5 lg:px-8"
        }
        style={
          isAndroid
            ? {
                paddingTop: "max(3.25rem, calc(env(safe-area-inset-top) + 1.25rem))",
                paddingBottom: "max(1.5rem, calc(env(safe-area-inset-bottom) + 1rem))",
              }
            : undefined
        }
      >
        {/* Top App Bar */}
        <header className="mb-6 flex items-center justify-between gap-3">
          <div className="flex min-w-0 items-center gap-3">
            <button
              type="button"
              onClick={() => setMenuOpen(true)}
              className="relative inline-flex h-10 w-10 shrink-0 items-center justify-center rounded-full border border-slate-200 bg-white text-slate-700 shadow-xs transition hover:bg-slate-100 dark:border-slate-800 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
              aria-label="Open menu"
            >
              <Menu className="h-5 w-5" />
              {fileServerRunning && (
                <span className="absolute right-1.5 top-1.5 h-2 w-2 rounded-full bg-emerald-500 ring-2 ring-white dark:ring-slate-900" />
              )}
            </button>

            <button
              type="button"
              onClick={() => navigate("main")}
              className="flex min-w-0 items-center gap-3 text-left"
            >
              <div className={isAndroid ? "translate-y-[1px]" : ""}>
                <Logo size={isAndroid ? 42 : 40} />
              </div>
              <div className="min-w-0">
                <h1 className="truncate text-xl font-bold leading-tight tracking-tight text-slate-900 dark:text-white">
                  Beamshare
                </h1>
                <p className="truncate text-xs text-slate-500 dark:text-slate-400">
                  {isTauriRuntime()
                    ? status?.device_name || "Loading…"
                    : "UI Preview · Run via Tauri for live P2P"}
                </p>
              </div>
            </button>
          </div>

          {!isAndroid && status && (
            <button
              type="button"
              onClick={handleToggleVisibility}
              className={`hidden items-center gap-2 rounded-full border px-3.5 py-1.5 text-xs font-semibold transition sm:inline-flex ${
                status.visibility_enabled
                  ? "border-emerald-200 bg-emerald-50 text-emerald-700 hover:bg-emerald-100 dark:border-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300"
                  : "border-slate-200 bg-white text-slate-600 hover:bg-slate-100 dark:border-slate-800 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800"
              }`}
              title="Toggle device visibility"
            >
              {status.visibility_enabled ? (
                <Radio className="h-3.5 w-3.5" />
              ) : (
                <EyeOff className="h-3.5 w-3.5" />
              )}
              <span>
                {activeSendTransfer?.state === "transferring" || activeReceive
                  ? "Connected"
                  : `${status.visibility_enabled ? "Visible" : "Hidden"}${status.local_ips[0] ? ` · ${status.local_ips[0]}` : ""}`}
              </span>
            </button>
          )}
        </header>

        {/* Active Screen */}
        <main>
          <AnimatePresence mode="wait">
            <motion.div
              key={screen}
              initial={{ opacity: 0, y: 10 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -6 }}
              transition={{ duration: 0.2, ease: [0.22, 1, 0.36, 1] }}
            >
              {status && screen === "main" && (
                <MainScreen
                  status={status}
                  devices={devices}
                  pendingCount={pendingRequests.length}
                  recentHistory={isAndroid ? history.slice(0, 3) : history}
                  onOpenSend={() => navigate("send")}
                  onOpenReceive={() => navigate("receive")}
                  onOpenHistory={() => navigate("history")}
                  onToggleVisibility={handleToggleVisibility}
                />
              )}

              {screen === "send" && (
                <SendScreen
                  files={selectedFiles}
                  devices={devices}
                  activeTransfer={activeSendTransfer}
                  statusMessage={sendStatusMsg}
                  errorMessage={sendError}
                  onPickFiles={() => handlePick(false)}
                  onPickFolder={() => handlePick(true)}
                  onRemoveFile={(id) =>
                    setSelectedFiles((prev) => prev.filter((f) => f.id !== id))
                  }
                  onConnectAndSend={handleConnectAndSend}
                  onAddManual={async (ip, port) => {
                    const dev = await addManualDevice(ip, port);
                    setDevices((prev) =>
                      prev.some((d) => d.device_id === dev.device_id) ? prev : [...prev, dev]
                    );
                    return dev;
                  }}
                  onCancel={handleCancelActiveSend}
                  onReset={(keepFiles = false) => {
                    setActiveSendId(null);
                    setSendError(null);
                    setSendStatusMsg("");
                    if (!keepFiles) {
                      setSelectedFiles([]);
                    }
                  }}
                  onBack={() => navigate("main")}
                />
              )}

              {status && screen === "receive" && (
                <ReceiveScreen
                  status={status}
                  pendingRequests={pendingRequests}
                  activeReceive={activeReceive}
                  completedReceive={completedReceive}
                  recentReceives={recentReceives}
                  onToggleVisibility={handleToggleVisibility}
                  onRespond={handleRespond}
                  onCancel={cancelTransfer}
                  onDismissCompleted={() => setCompletedReceiveId(null)}
                  onBack={() => navigate("main")}
                />
              )}

              {screen === "history" && (
                <HistoryScreen
                  items={history}
                  onClear={() => {
                    setHistory([]);
                    pushToast("History cleared", undefined, "info");
                  }}
                  onBack={() => navigate("main")}
                />
              )}

              {screen === "explorer" && (
                <AndroidFileAccessScreen
                  onBack={() => navigate("main")}
                  onNotify={pushToast}
                  onServerStatusChange={setFileServerRunning}
                  onRecordHistory={recordHistory}
                />
              )}

              {screen === "privacy" && (
                <PrivacyPolicyScreen onBack={() => navigate("main")} />
              )}
            </motion.div>
          </AnimatePresence>
        </main>
      </div>

      {/* Slide-out 3-bar Navigation Drawer */}
      <AnimatePresence>
      {menuOpen && (
        <motion.div
          key="nav-drawer-backdrop"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: 0.18 }}
          className="fixed inset-0 z-50 flex bg-slate-900/45 backdrop-blur-xs"
          onClick={(e) => e.target === e.currentTarget && setMenuOpen(false)}
        >
          <motion.aside
            initial={{ x: "-100%" }}
            animate={{ x: 0 }}
            exit={{ x: "-100%" }}
            transition={{ type: "spring", stiffness: 320, damping: 32 }}
            className="flex h-full w-72 max-w-[85vw] flex-col border-r border-slate-200 bg-white p-5 shadow-2xl dark:border-slate-800 dark:bg-slate-900"
            style={
              isAndroid
                ? {
                    paddingTop: "max(3.25rem, calc(env(safe-area-inset-top) + 1.25rem))",
                    paddingBottom: "max(1.25rem, calc(env(safe-area-inset-bottom) + 1rem))",
                  }
                : undefined
            }
          >
            <div className="mb-6 flex items-center justify-between">
              <div className="flex items-center gap-2.5">
                <Logo size={32} />
                <span className="text-lg font-bold tracking-tight text-slate-900 dark:text-white">
                  Beamshare
                </span>
              </div>
              <button
                type="button"
                onClick={() => setMenuOpen(false)}
                className="rounded-full p-2 text-slate-500 transition hover:bg-slate-100 dark:hover:bg-slate-800"
                aria-label="Close menu"
              >
                <X className="h-5 w-5" />
              </button>
            </div>

            <nav className="flex-1 space-y-1.5">
              <button
                type="button"
                onClick={() => navigate("main")}
                className={`flex w-full items-center gap-3 rounded-2xl px-3.5 py-2.5 text-sm font-semibold transition ${
                  screen === "main"
                    ? "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
                    : "text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
                }`}
              >
                <Home className="h-4.5 w-4.5" />
                Home
              </button>

              <button
                type="button"
                onClick={() => navigate("send")}
                className={`flex w-full items-center gap-3 rounded-2xl px-3.5 py-2.5 text-sm font-semibold transition ${
                  screen === "send"
                    ? "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
                    : "text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
                }`}
              >
                <ArrowUpRight className="h-4.5 w-4.5" />
                Send Files
              </button>

              <button
                type="button"
                onClick={() => navigate("receive")}
                className={`flex w-full items-center justify-between rounded-2xl px-3.5 py-2.5 text-sm font-semibold transition ${
                  screen === "receive"
                    ? "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
                    : "text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
                }`}
              >
                <span className="flex items-center gap-3">
                  <ArrowDownLeft className="h-4.5 w-4.5" />
                  Receive Files
                </span>
                {pendingRequests.length > 0 && (
                  <span className="rounded-full bg-blue-600 px-2 py-0.5 text-[11px] font-bold text-white">
                    {pendingRequests.length}
                  </span>
                )}
              </button>

              <button
                type="button"
                onClick={() => navigate("history")}
                className={`flex w-full items-center justify-between rounded-2xl px-3.5 py-2.5 text-sm font-semibold transition ${
                  screen === "history"
                    ? "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
                    : "text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
                }`}
              >
                <span className="flex items-center gap-3">
                  <Clock className="h-4.5 w-4.5" />
                  History
                </span>
                {history.length > 0 && (
                  <span className="rounded-full bg-slate-100 px-2 py-0.5 font-mono text-[11px] font-semibold text-slate-600 dark:bg-slate-800 dark:text-slate-300">
                    {history.length}
                  </span>
                )}
              </button>

              <div className="my-3 border-t border-slate-100 dark:border-slate-800" />

              <button
                type="button"
                onClick={() => navigate("explorer")}
                className={`flex w-full items-center justify-between rounded-2xl px-3.5 py-3 text-left text-sm font-semibold transition ${
                  screen === "explorer"
                    ? "bg-violet-50 text-violet-700 dark:bg-violet-500/15 dark:text-violet-300"
                    : "text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
                }`}
              >
                <span className="flex items-center gap-3">
                  <FolderSearch className="h-4.5 w-4.5" />
                  <span>
                    <span className="block leading-tight">Android File Access</span>
                    <span className="block text-[11px] font-normal text-slate-400 dark:text-slate-500">
                      Browser &amp; live streaming
                    </span>
                  </span>
                </span>
                {fileServerRunning && (
                  <span className="h-2.5 w-2.5 rounded-full bg-emerald-500" title="Sharing active" />
                )}
              </button>
            </nav>

            <div className="mt-4 space-y-1 border-t border-slate-100 pt-3 dark:border-slate-800">
              <button
                type="button"
                onClick={() => navigate("privacy")}
                className={`flex w-full items-center gap-3 rounded-2xl px-3.5 py-2.5 text-sm font-semibold transition ${
                  screen === "privacy"
                    ? "bg-emerald-50 text-emerald-700 dark:bg-emerald-500/15 dark:text-emerald-300"
                    : "text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
                }`}
              >
                <ShieldCheck className="h-4.5 w-4.5" />
                Privacy &amp; Policy
              </button>

              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false);
                  openExternalUrl("https://github.com/pralayrabha/Beamshare");
                }}
                className="flex w-full items-center gap-3 rounded-2xl px-3.5 py-2.5 text-sm font-semibold text-slate-700 transition hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
              >
                <MessageSquare className="h-4.5 w-4.5" />
                Feedback
              </button>

              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false);
                  setSettingsOpen(true);
                }}
                className="flex w-full items-center gap-3 rounded-2xl px-3.5 py-2.5 text-sm font-semibold text-slate-700 transition hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
              >
                <SettingsIcon className="h-4.5 w-4.5" />
                Settings
              </button>
            </div>
          </motion.aside>
        </motion.div>
      )}
      </AnimatePresence>

      {settingsOpen && status && (
        <SettingsModal
          status={status}
          onSave={handleSaveSettings}
          onClose={() => setSettingsOpen(false)}
        />
      )}

      <ToastStack
        items={toasts}
        onDismiss={(id) => setToasts((prev) => prev.filter((t) => t.id !== id))}
      />
    </div>
  );
}
export default App;
