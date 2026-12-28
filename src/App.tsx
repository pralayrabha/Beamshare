import { useCallback, useEffect, useState } from "react";
import { Settings as SettingsIcon } from "lucide-react";
import {
  addManualDevice,
  cancelTransfer,
  getStatus,
  isTauriRuntime,
  listDevices,
  listPendingRequests,
  listTransfers,
  pickFiles,
  pushOsNotification,
  respondToRequest,
  sendFiles,
  setVisibility,
  subscribeEvents,
  updateSettings,
} from "./api/beamshare";
import { Logo } from "./components/Logo";
import { MainScreen } from "./components/MainScreen";
import { ReceiveScreen } from "./components/ReceiveScreen";
import { SendScreen } from "./components/SendScreen";
import { SettingsModal } from "./components/SettingsModal";
import { ToastStack, type ToastItem } from "./components/Toast";
import type {
  DiscoveredDevice,
  EngineStatus,
  IncomingRequestNotice,
  SelectedFile,
  ThemeMode,
  TransferSnapshot,
} from "./types";

type Screen = "main" | "send" | "receive";

function applyTheme(mode: ThemeMode) {
  const root = document.documentElement;
  const prefersDark = window.matchMedia?.("(prefers-color-scheme: dark)").matches;
  const dark = mode === "dark" || (mode === "system" && prefersDark);
  root.classList.toggle("dark", dark);
}

export function App() {
  const [screen, setScreen] = useState<Screen>("main");
  const [status, setStatus] = useState<EngineStatus | null>(null);
  const [devices, setDevices] = useState<DiscoveredDevice[]>([]);
  const [selectedFiles, setSelectedFiles] = useState<SelectedFile[]>([]);
  const [pendingRequests, setPendingRequests] = useState<IncomingRequestNotice[]>([]);
  const [transfers, setTransfers] = useState<TransferSnapshot[]>([]);
  const [activeSendId, setActiveSendId] = useState<string | null>(null);
  const [sendStatusMsg, setSendStatusMsg] = useState("");
  const [sendError, setSendError] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [toasts, setToasts] = useState<ToastItem[]>([]);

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
    const [st, devs, reqs, trs] = await Promise.all([
      getStatus(),
      listDevices(),
      listPendingRequests(),
      listTransfers(),
    ]);
    setStatus(st);
    applyTheme(st.theme);
    setDevices(devs);
    setPendingRequests(reqs);
    setTransfers(trs);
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
  const recentReceives = transfers.filter(
    (t) => t.direction === "receive" && t.state !== "transferring"
  );

  return (
    <div className="min-h-screen bg-slate-50 text-slate-900 transition-colors dark:bg-slate-950 dark:text-white">
      <div className="mx-auto max-w-2xl px-4 py-6 sm:px-6">
        {/* Top App Bar */}
        <header className="mb-6 flex items-center justify-between gap-4">
          <button
            type="button"
            onClick={() => setScreen("main")}
            className="flex items-center gap-3 text-left"
          >
            <Logo size={40} />
            <div>
              <h1 className="text-xl font-bold leading-tight tracking-tight text-slate-900 dark:text-white">
                Beamshare
              </h1>
              <p className="text-xs text-slate-500 dark:text-slate-400">
                {isTauriRuntime()
                  ? status?.device_name || "Loading…"
                  : "UI Preview · Run via Tauri for live P2P"}
              </p>
            </div>
          </button>

          <button
            type="button"
            onClick={() => setSettingsOpen(true)}
            className="inline-flex h-10 w-10 items-center justify-center rounded-full border border-slate-200 bg-white text-slate-600 shadow-xs transition hover:bg-slate-100 dark:border-slate-800 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800"
            aria-label="Open settings"
          >
            <SettingsIcon className="h-5 w-5" />
          </button>
        </header>

        {/* Active Screen */}
        <main>
          {status && screen === "main" && (
            <MainScreen
              status={status}
              devices={devices}
              pendingCount={pendingRequests.length}
              onOpenSend={() => {
                setSendError(null);
                setActiveSendId(null);
                setScreen("send");
              }}
              onOpenReceive={() => setScreen("receive")}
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
              onReset={() => {
                setActiveSendId(null);
                setSendError(null);
                if (activeSendTransfer?.state === "completed") {
                  setSelectedFiles([]);
                }
              }}
              onBack={() => setScreen("main")}
            />
          )}

          {status && screen === "receive" && (
            <ReceiveScreen
              status={status}
              pendingRequests={pendingRequests}
              activeReceive={activeReceive}
              recentReceives={recentReceives}
              onToggleVisibility={handleToggleVisibility}
              onRespond={handleRespond}
              onCancel={cancelTransfer}
              onBack={() => setScreen("main")}
            />
          )}
        </main>
      </div>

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
