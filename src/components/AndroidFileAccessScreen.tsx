import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  ArrowUp,
  Check,
  ChevronRight,
  Copy,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  File as FileIcon,
  FileAudio,
  FileImage,
  FileVideo,
  Folder,
  FolderOpen,
  HardDrive,
  Loader2,
  Play,
  Radio,
  RefreshCw,
  Search,
  Server,
  Smartphone,
  Square,
  Trash2,
  Upload,
  Wifi,
  X,
} from "lucide-react";
import {
  buildStreamUrl,
  deleteExplorerEntry,
  discoverExplorerDevices,
  downloadExplorerFile,
  formatBytes,
  getExplorerStreamToken,
  getFileServerStatus,
  isAndroidRuntime,
  isTauriRuntime,
  listExplorerFiles,
  pickDownloadFolder,
  pickRawUploadPaths,
  startFileServer,
  stopFileServer,
  uploadExplorerFiles,
} from "../api/beamshare";
import type { ExplorerDevice, FileServerStatus, RemoteFileEntry } from "../types";

type TabId = "browse" | "host";
type MediaKind = "video" | "audio" | "image";

const VIDEO_EXTS = new Set(["mp4", "mkv", "webm", "mov", "avi", "m4v", "3gp"]);
const AUDIO_EXTS = new Set(["mp3", "wav", "ogg", "flac", "m4a", "aac", "opus"]);
const IMAGE_EXTS = new Set(["jpg", "jpeg", "png", "gif", "webp", "bmp", "svg"]);

function fileExt(name: string): string {
  const idx = name.lastIndexOf(".");
  return idx >= 0 ? name.slice(idx + 1).toLowerCase() : "";
}

function getMediaKind(entry: RemoteFileEntry): MediaKind | null {
  if (entry.is_dir) return null;
  const ext = fileExt(entry.name);
  if (VIDEO_EXTS.has(ext)) return "video";
  if (AUDIO_EXTS.has(ext)) return "audio";
  if (IMAGE_EXTS.has(ext)) return "image";
  return null;
}

function formatModified(ts: number): string {
  if (!ts || ts <= 0) return "";
  try {
    return new Date(ts * 1000).toLocaleDateString(undefined, {
      month: "short",
      day: "numeric",
      year: "numeric",
    });
  } catch {
    return "";
  }
}

function EntryIcon({ entry }: { entry: RemoteFileEntry }) {
  if (entry.is_dir) return <Folder className="h-5 w-5 text-amber-500" />;
  const kind = getMediaKind(entry);
  if (kind === "video") return <FileVideo className="h-5 w-5 text-violet-500" />;
  if (kind === "audio") return <FileAudio className="h-5 w-5 text-pink-500" />;
  if (kind === "image") return <FileImage className="h-5 w-5 text-emerald-500" />;
  return <FileIcon className="h-5 w-5 text-blue-500" />;
}

export function AndroidFileAccessScreen({
  onBack,
  onNotify,
  onServerStatusChange,
}: {
  onBack: () => void;
  onNotify: (title: string, body?: string, level?: "info" | "success" | "warning" | "error") => void;
  onServerStatusChange?: (running: boolean) => void;
}) {
  const isAndroid = isAndroidRuntime();
  const [tab, setTab] = useState<TabId>("browse");

  // --- Client / Browser & Stream state ---
  const [devices, setDevices] = useState<ExplorerDevice[]>([]);
  const [host, setHost] = useState("");
  const [port, setPort] = useState("8080");
  const [pin, setPin] = useState("");
  const [showPin, setShowPin] = useState(false);

  const [connected, setConnected] = useState(false);
  const [connectedLabel, setConnectedLabel] = useState("");
  const [currentPath, setCurrentPath] = useState("");
  const [entries, setEntries] = useState<RemoteFileEntry[]>([]);
  const [filterQuery, setFilterQuery] = useState("");
  const [busy, setBusy] = useState(false);
  const [clientErr, setClientErr] = useState<string | null>(null);
  const [streamToken, setStreamToken] = useState<string>("");
  const [streamingEntry, setStreamingEntry] = useState<{
    entry: RemoteFileEntry;
    kind: MediaKind;
    url: string;
  } | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<RemoteFileEntry | null>(null);
  const [uploading, setUploading] = useState(false);
  const [downloadingPath, setDownloadingPath] = useState<string | null>(null);

  // --- Host / Share This Device state ---
  const [serverStatus, setServerStatus] = useState<FileServerStatus | null>(null);
  const [hostRoot, setHostRoot] = useState(isAndroid ? "/storage/emulated/0" : "");
  const [hostPort, setHostPort] = useState("8080");
  const [hostBusy, setHostBusy] = useState(false);
  const [hostErr, setHostErr] = useState<string | null>(null);
  const [copiedField, setCopiedField] = useState<"addr" | "pin" | null>(null);

  const copyTimerRef = useRef<number | null>(null);

  // Poll mDNS explorer devices while browsing & disconnected
  useEffect(() => {
    if (tab !== "browse" || connected) return;
    let active = true;
    const poll = async () => {
      try {
        const list = await discoverExplorerDevices();
        if (active) setDevices(list);
      } catch {
        // Ignore discovery polling errors.
      }
    };
    poll();
    const timer = window.setInterval(poll, 2000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [tab, connected]);

  // Load host file server status on mount
  const loadHostStatus = useCallback(async () => {
    try {
      const s = await getFileServerStatus();
      setServerStatus(s);
      setHostRoot((prev) => prev || s.root_path);
      setHostPort(String(s.port || 8080));
      onServerStatusChange?.(s.running);
    } catch {
      // Ignore status errors in preview.
    }
  }, [onServerStatusChange]);

  useEffect(() => {
    loadHostStatus();
  }, [loadHostStatus]);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
    };
  }, []);

  const parsedPort = Math.max(1, Math.min(65535, Number(port) || 8080));

  const fetchDir = useCallback(
    async (targetHost: string, targetPort: number, targetPin: string, relPath: string) => {
      setBusy(true);
      setClientErr(null);
      try {
        const list = await listExplorerFiles(targetHost, targetPort, targetPin, relPath);
        setEntries(list);
        setCurrentPath(relPath);
        setFilterQuery("");
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setClientErr(msg);
        throw e;
      } finally {
        setBusy(false);
      }
    },
    []
  );

  async function handleConnect(e?: React.FormEvent, overrideHost?: string, overridePort?: number, label?: string) {
    if (e) e.preventDefault();
    const targetHost = (overrideHost ?? host).trim();
    const targetPort = overridePort ?? parsedPort;
    const targetPin = pin.trim();

    if (!targetHost) {
      setClientErr("Select a discovered phone or enter its local IP address.");
      return;
    }
    if (targetPin.length < 4) {
      setClientErr("Enter the 6-digit PIN shown on the Android device.");
      return;
    }

    setHost(targetHost);
    setPort(String(targetPort));
    setClientErr(null);
    setConfirmDelete(null);
    setStreamingEntry(null);

    try {
      await fetchDir(targetHost, targetPort, targetPin, "");
      const token = await getExplorerStreamToken(targetHost, targetPort, targetPin).catch(() => "");
      setStreamToken(token);
      setConnected(true);
      setConnectedLabel(label || `${targetHost}:${targetPort}`);
      onNotify("Connected to Android files", `${targetHost}:${targetPort}`, "success");
    } catch {
      setConnected(false);
    }
  }

  function handleDisconnect() {
    setConnected(false);
    setConnectedLabel("");
    setEntries([]);
    setCurrentPath("");
    setStreamToken("");
    setStreamingEntry(null);
    setConfirmDelete(null);
    setClientErr(null);
    setFilterQuery("");
  }

  async function handleOpenStream(entry: RemoteFileEntry) {
    const kind = getMediaKind(entry);
    if (!kind) return;
    setClientErr(null);
    try {
      let tok = streamToken;
      if (!tok) {
        tok = await getExplorerStreamToken(host, parsedPort, pin.trim());
        setStreamToken(tok);
      }
      const url = buildStreamUrl(host, parsedPort, entry.path, tok);
      setStreamingEntry({ entry, kind, url });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setClientErr(msg);
      onNotify("Could not start stream", msg, "error");
    }
  }

  async function handleDownload(entry: RemoteFileEntry, openAfter: boolean) {
    setDownloadingPath(entry.path);
    setClientErr(null);
    try {
      const saved = await downloadExplorerFile(
        host,
        parsedPort,
        pin.trim(),
        entry.path,
        entry.name,
        openAfter
      );
      onNotify(
        openAfter ? "Downloaded & opened" : "File downloaded",
        saved,
        "success"
      );
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setClientErr(msg);
      onNotify("Download failed", msg, "error");
    } finally {
      setDownloadingPath(null);
    }
  }

  async function handleUpload() {
    setClientErr(null);
    try {
      const paths = await pickRawUploadPaths();
      if (paths.length === 0) return;
      setUploading(true);
      const count = await uploadExplorerFiles(host, parsedPort, pin.trim(), currentPath, paths);
      onNotify(
        "Upload complete",
        `${count} file${count === 1 ? "" : "s"} uploaded to phone`,
        "success"
      );
      await fetchDir(host, parsedPort, pin.trim(), currentPath);
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setClientErr(msg);
      onNotify("Upload failed", msg, "error");
    } finally {
      setUploading(false);
    }
  }

  async function handleDeleteConfirmed(entry: RemoteFileEntry) {
    setConfirmDelete(null);
    setClientErr(null);
    try {
      await deleteExplorerEntry(host, parsedPort, pin.trim(), entry.path);
      if (streamingEntry?.entry.path === entry.path) setStreamingEntry(null);
      onNotify("Deleted", entry.name, "success");
      await fetchDir(host, parsedPort, pin.trim(), currentPath);
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setClientErr(msg);
      onNotify("Delete failed", msg, "error");
    }
  }

  async function handleStartHost(forceNewPin = false) {
    setHostBusy(true);
    setHostErr(null);
    try {
      const portNum = Math.max(1024, Math.min(65535, Number(hostPort) || 8080));
      const next = await startFileServer({
        rootPath: hostRoot.trim() || undefined,
        pin: forceNewPin ? undefined : serverStatus?.pin || undefined,
        port: portNum,
      });
      setServerStatus(next);
      setHostRoot(next.root_path);
      setHostPort(String(next.port));
      onServerStatusChange?.(true);
      onNotify(
        forceNewPin ? "PIN regenerated" : "File server started",
        `Share PIN ${next.pin} on local Wi-Fi`,
        "success"
      );
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setHostErr(msg);
      onNotify("Could not start server", msg, "error");
    } finally {
      setHostBusy(false);
    }
  }

  async function handleStopHost() {
    setHostBusy(true);
    setHostErr(null);
    try {
      const next = await stopFileServer();
      setServerStatus(next);
      onServerStatusChange?.(false);
      onNotify("File server stopped", undefined, "info");
    } catch (e) {
      setHostErr(e instanceof Error ? e.message : String(e));
    } finally {
      setHostBusy(false);
    }
  }

  async function copyText(val: string, field: "addr" | "pin") {
    try {
      await navigator.clipboard.writeText(val);
      setCopiedField(field);
      if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => setCopiedField(null), 1800);
    } catch {
      onNotify("Copy unavailable", val, "info");
    }
  }

  const breadcrumbs = useMemo(() => {
    if (!currentPath) return [];
    const parts = currentPath.split("/").filter(Boolean);
    return parts.map((name, idx) => ({
      name,
      path: parts.slice(0, idx + 1).join("/"),
    }));
  }, [currentPath]);

  const parentPath = breadcrumbs.length > 1 ? breadcrumbs[breadcrumbs.length - 2].path : "";

  const visibleEntries = useMemo(() => {
    const q = filterQuery.trim().toLowerCase();
    if (!q) return entries;
    return entries.filter((e) => e.name.toLowerCase().includes(q));
  }, [entries, filterQuery]);

  return (
    <div className="space-y-5">
      {/* Header row */}
      <div className="flex items-center justify-between gap-2">
        <button
          type="button"
          onClick={onBack}
          className="inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-sm font-semibold text-slate-600 transition hover:bg-slate-200/70 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          <ArrowLeft className="h-4 w-4" />
          Back
        </button>

        <div className="inline-flex rounded-full bg-slate-200/70 p-1 dark:bg-slate-800">
          <button
            type="button"
            onClick={() => setTab("browse")}
            className={`rounded-full px-3.5 py-1.5 text-xs font-semibold transition ${
              tab === "browse"
                ? "bg-white text-slate-900 shadow-xs dark:bg-slate-900 dark:text-white"
                : "text-slate-600 hover:text-slate-900 dark:text-slate-400 dark:hover:text-white"
            }`}
          >
            Browse &amp; Stream
          </button>
          <button
            type="button"
            onClick={() => setTab("host")}
            className={`inline-flex items-center gap-1.5 rounded-full px-3.5 py-1.5 text-xs font-semibold transition ${
              tab === "host"
                ? "bg-white text-slate-900 shadow-xs dark:bg-slate-900 dark:text-white"
                : "text-slate-600 hover:text-slate-900 dark:text-slate-400 dark:hover:text-white"
            }`}
          >
            {serverStatus?.running && (
              <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
            )}
            Share This Device
          </button>
        </div>
      </div>

      {/* BROWSE & STREAM TAB */}
      {tab === "browse" && (
        <section className="rounded-3xl border border-slate-200 bg-white p-5 shadow-sm sm:p-6 dark:border-slate-800 dark:bg-slate-900">
          {!connected ? (
            <div className="space-y-5">
              <div>
                <h2 className="text-xl font-bold text-slate-900 dark:text-white">
                  Android File Browser &amp; Streaming
                </h2>
                <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                  Browse folders, upload/download files, and stream videos, audio, or photos directly over local Wi-Fi or hotspot — no internet required.
                </p>
              </div>

              {!isTauriRuntime() && (
                <div className="rounded-2xl border border-amber-200 bg-amber-50 px-4 py-3 text-xs text-amber-800 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
                  UI preview mode — open the installed Beamshare desktop or Android app to connect over your local network.
                </div>
              )}

              {/* Discovered phones */}
              <div>
                <div className="mb-2.5 flex items-center justify-between">
                  <span className="text-xs font-semibold uppercase tracking-wider text-slate-400">
                    Nearby Phones (_rustphonelink._tcp)
                  </span>
                  <span className="inline-flex items-center gap-1.5 text-[11px] font-medium text-blue-600 dark:text-blue-400">
                    <Radio className="h-3.5 w-3.5 animate-pulse" />
                    Scanning…
                  </span>
                </div>

                {devices.length === 0 ? (
                  <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-slate-200 bg-slate-50/70 px-4 py-6 text-center dark:border-slate-700 dark:bg-slate-800/40">
                    <Wifi className="mb-2 h-5 w-5 text-slate-400" />
                    <p className="text-xs font-medium text-slate-700 dark:text-slate-300">
                      No file server detected yet
                    </p>
                    <p className="mt-1 max-w-sm text-[11px] text-slate-500 dark:text-slate-400">
                      On your Android phone, open <strong>Share This Device</strong> (or the standalone Explorer app) and tap <strong>Start Sharing</strong>. You can also enter the IP manually below.
                    </p>
                  </div>
                ) : (
                  <div className={`grid gap-2.5 sm:grid-cols-2 ${isAndroid ? "" : "lg:grid-cols-3"}`}>
                    {devices.map((dev) => {
                      const selected = host === dev.host && Number(port) === dev.port;
                      return (
                        <button
                          key={`${dev.host}:${dev.port}`}
                          type="button"
                          onClick={() => {
                            setHost(dev.host);
                            setPort(String(dev.port));
                            if (pin.trim().length >= 4) {
                              handleConnect(undefined, dev.host, dev.port, dev.name);
                            }
                          }}
                          className={`flex items-center gap-3 rounded-2xl border p-3.5 text-left transition ${
                            selected
                              ? "border-blue-500 bg-blue-50/70 dark:bg-blue-500/15"
                              : "border-slate-200 bg-slate-50 hover:border-blue-400 dark:border-slate-700 dark:bg-slate-800/70"
                          }`}
                        >
                          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-white text-blue-600 shadow-xs dark:bg-slate-900 dark:text-blue-400">
                            <Smartphone className="h-5 w-5" />
                          </div>
                          <div className="min-w-0 flex-1">
                            <p className="truncate text-sm font-bold text-slate-900 dark:text-white">
                              {dev.name}
                            </p>
                            <p className="truncate font-mono text-[11px] text-slate-500 dark:text-slate-400">
                              {dev.host}:{dev.port}
                            </p>
                          </div>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>

              {/* Manual IP + PIN form */}
              <form onSubmit={handleConnect} className="space-y-3 border-t border-slate-100 pt-4 dark:border-slate-800">
                <div className="grid gap-3 sm:grid-cols-3">
                  <div className="sm:col-span-2">
                    <label className="mb-1 block text-xs font-semibold text-slate-600 dark:text-slate-300">
                      Phone IP Address
                    </label>
                    <input
                      type="text"
                      value={host}
                      onChange={(e) => setHost(e.target.value)}
                      placeholder="e.g. 192.168.43.1"
                      className="w-full rounded-2xl border border-slate-200 bg-slate-50 px-3.5 py-2.5 font-mono text-sm text-slate-900 outline-none transition focus:border-blue-500 focus:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-white"
                    />
                  </div>
                  <div>
                    <label className="mb-1 block text-xs font-semibold text-slate-600 dark:text-slate-300">
                      Port
                    </label>
                    <input
                      type="number"
                      min={1}
                      max={65535}
                      value={port}
                      onChange={(e) => setPort(e.target.value)}
                      className="w-full rounded-2xl border border-slate-200 bg-slate-50 px-3.5 py-2.5 font-mono text-sm text-slate-900 outline-none transition focus:border-blue-500 focus:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-white"
                    />
                  </div>
                </div>

                <div>
                  <label className="mb-1 block text-xs font-semibold text-slate-600 dark:text-slate-300">
                    6-Digit Access PIN
                  </label>
                  <div className="flex gap-2">
                    <div className="relative flex-1">
                      <input
                        type={showPin ? "text" : "password"}
                        inputMode="numeric"
                        maxLength={12}
                        value={pin}
                        onChange={(e) => setPin(e.target.value)}
                        placeholder="Enter PIN shown on phone"
                        className="w-full rounded-2xl border border-slate-200 bg-slate-50 py-2.5 pl-4 pr-10 font-mono text-sm tracking-widest text-slate-900 outline-none transition focus:border-blue-500 focus:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-white"
                      />
                      <button
                        type="button"
                        onClick={() => setShowPin((v) => !v)}
                        className="absolute right-2.5 top-1/2 -translate-y-1/2 rounded-full p-1 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
                        aria-label={showPin ? "Hide PIN" : "Show PIN"}
                      >
                        {showPin ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
                      </button>
                    </div>
                    <button
                      type="submit"
                      disabled={busy}
                      className="inline-flex shrink-0 items-center gap-2 rounded-2xl bg-blue-600 px-5 py-2.5 text-sm font-bold text-white shadow-sm transition hover:bg-blue-700 disabled:opacity-60"
                    >
                      {busy && <Loader2 className="h-4 w-4 animate-spin" />}
                      Connect
                    </button>
                  </div>
                </div>

                {clientErr && (
                  <div className="rounded-2xl border border-rose-200 bg-rose-50 px-4 py-2.5 text-xs font-medium text-rose-700 dark:border-rose-500/30 dark:bg-rose-500/10 dark:text-rose-300">
                    {clientErr}
                  </div>
                )}

                <p className="text-[11px] text-slate-400 dark:text-slate-500">
                  Uses PIN-authenticated local HTTP (with one-time stream tokens for video/audio scrubbing). Use only on trusted Wi-Fi or your personal mobile hotspot.
                </p>
              </form>
            </div>
          ) : (
            <div className="space-y-4">
              {/* Connected toolbar */}
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-100 pb-3 dark:border-slate-800">
                <div className="flex items-center gap-2.5">
                  <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400">
                    <Smartphone className="h-4 w-4" />
                  </div>
                  <div>
                    <p className="text-sm font-bold text-slate-900 dark:text-white">
                      {connectedLabel}
                    </p>
                    <p className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                      http://{host}:{parsedPort} · Range streaming ready
                    </p>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    disabled={uploading}
                    onClick={handleUpload}
                    className="inline-flex items-center gap-1.5 rounded-full bg-blue-600 px-3.5 py-1.5 text-xs font-semibold text-white transition hover:bg-blue-700 disabled:opacity-60"
                  >
                    {uploading ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Upload className="h-3.5 w-3.5" />
                    )}
                    Upload
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => fetchDir(host, parsedPort, pin.trim(), currentPath).catch(() => {})}
                    className="inline-flex h-8 w-8 items-center justify-center rounded-full border border-slate-200 text-slate-600 transition hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                    aria-label="Refresh folder"
                  >
                    <RefreshCw className={`h-3.5 w-3.5 ${busy ? "animate-spin" : ""}`} />
                  </button>
                  <button
                    type="button"
                    onClick={handleDisconnect}
                    className="rounded-full border border-slate-200 px-3 py-1.5 text-xs font-semibold text-slate-600 transition hover:bg-rose-50 hover:text-rose-600 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-rose-500/15 dark:hover:text-rose-400"
                  >
                    Disconnect
                  </button>
                </div>
              </div>

              {/* Breadcrumbs + filter */}
              <div className="flex flex-col gap-2.5 sm:flex-row sm:items-center sm:justify-between">
                <div className="flex min-w-0 flex-wrap items-center gap-1 text-xs">
                  {currentPath && (
                    <button
                      type="button"
                      onClick={() => fetchDir(host, parsedPort, pin.trim(), parentPath).catch(() => {})}
                      className="mr-1 inline-flex h-7 w-7 items-center justify-center rounded-full bg-slate-100 text-slate-600 transition hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-300 dark:hover:bg-slate-700"
                      aria-label="Up one folder"
                    >
                      <ArrowUp className="h-3.5 w-3.5" />
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => fetchDir(host, parsedPort, pin.trim(), "").catch(() => {})}
                    className={`inline-flex items-center gap-1 rounded-full px-2.5 py-1 font-semibold transition ${
                      currentPath === ""
                        ? "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
                        : "text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800"
                    }`}
                  >
                    <HardDrive className="h-3.5 w-3.5" />
                    Phone
                  </button>
                  {breadcrumbs.map((crumb, idx) => (
                    <div key={crumb.path} className="inline-flex items-center gap-1">
                      <ChevronRight className="h-3.5 w-3.5 text-slate-400" />
                      <button
                        type="button"
                        onClick={() => fetchDir(host, parsedPort, pin.trim(), crumb.path).catch(() => {})}
                        className={`max-w-[140px] truncate rounded-full px-2.5 py-1 font-semibold transition ${
                          idx === breadcrumbs.length - 1
                            ? "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
                            : "text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800"
                        }`}
                      >
                        {crumb.name}
                      </button>
                    </div>
                  ))}
                </div>

                <div className="relative sm:w-44">
                  <Search className="pointer-events-none absolute left-3 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
                  <input
                    type="text"
                    value={filterQuery}
                    onChange={(e) => setFilterQuery(e.target.value)}
                    placeholder="Filter folder…"
                    className="w-full rounded-full border border-slate-200 bg-slate-50 py-1.5 pl-8 pr-3 text-xs text-slate-900 outline-none focus:border-blue-500 dark:border-slate-700 dark:bg-slate-800 dark:text-white"
                  />
                </div>
              </div>

              {clientErr && (
                <div className="rounded-2xl border border-rose-200 bg-rose-50 px-4 py-2.5 text-xs font-medium text-rose-700 dark:border-rose-500/30 dark:bg-rose-500/10 dark:text-rose-300">
                  {clientErr}
                </div>
              )}

              {/* Inline delete confirmation */}
              {confirmDelete && (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-2xl border border-rose-200 bg-rose-50 px-4 py-3 text-xs dark:border-rose-500/30 dark:bg-rose-500/10">
                  <span className="min-w-0 flex-1 truncate font-medium text-rose-700 dark:text-rose-300">
                    Delete <strong>{confirmDelete.name}</strong>
                    {confirmDelete.is_dir ? " (empty folder)" : ""}?
                  </span>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      onClick={() => handleDeleteConfirmed(confirmDelete)}
                      className="rounded-full bg-rose-600 px-3 py-1 font-semibold text-white hover:bg-rose-700"
                    >
                      Delete
                    </button>
                    <button
                      type="button"
                      onClick={() => setConfirmDelete(null)}
                      className="rounded-full border border-rose-200 bg-white px-3 py-1 font-semibold text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              )}

              {/* Entries list */}
              {busy && entries.length === 0 ? (
                <div className="flex items-center justify-center py-12 text-slate-500">
                  <Loader2 className="mr-2 h-5 w-5 animate-spin" />
                  Loading folder…
                </div>
              ) : visibleEntries.length === 0 ? (
                <div className="rounded-2xl border border-dashed border-slate-200 bg-slate-50/70 px-4 py-10 text-center text-sm text-slate-500 dark:border-slate-700 dark:bg-slate-800/40 dark:text-slate-400">
                  {filterQuery ? "No matching items in this folder." : "This folder is empty."}
                </div>
              ) : (
                <div className={`${isAndroid ? "max-h-[420px]" : "max-h-[60vh]"} space-y-2 overflow-y-auto pr-1`}>
                  {visibleEntries.map((entry) => {
                    const mediaKind = getMediaKind(entry);
                    const isDownloading = downloadingPath === entry.path;
                    return (
                      <div
                        key={entry.path}
                        className="flex items-center gap-3 rounded-2xl border border-slate-200/80 bg-slate-50 p-3 transition hover:border-slate-300 dark:border-slate-800 dark:bg-slate-800/60 dark:hover:border-slate-700"
                      >
                        <button
                          type="button"
                          onClick={() => {
                            if (entry.is_dir) {
                              fetchDir(host, parsedPort, pin.trim(), entry.path).catch(() => {});
                            } else if (mediaKind) {
                              handleOpenStream(entry);
                            } else {
                              handleDownload(entry, !isAndroid);
                            }
                          }}
                          className="flex min-w-0 flex-1 items-center gap-3 text-left"
                        >
                          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-white shadow-xs dark:bg-slate-900">
                            <EntryIcon entry={entry} />
                          </div>
                          <div className="min-w-0 flex-1">
                            <p className="truncate text-sm font-semibold text-slate-900 dark:text-white">
                              {entry.name}
                            </p>
                            <p className="text-xs text-slate-500 dark:text-slate-400">
                              {entry.is_dir ? "Folder" : formatBytes(entry.size)}
                              {entry.modified_timestamp > 0
                                ? ` · ${formatModified(entry.modified_timestamp)}`
                                : ""}
                            </p>
                          </div>
                        </button>

                        <div className="flex shrink-0 items-center gap-1">
                          {mediaKind && (
                            <button
                              type="button"
                              onClick={() => handleOpenStream(entry)}
                              className="inline-flex items-center gap-1 rounded-full bg-violet-600 px-3 py-1.5 text-[11px] font-bold text-white transition hover:bg-violet-700"
                              title="Stream live"
                            >
                              <Play className="h-3 w-3 fill-current" />
                              Stream
                            </button>
                          )}
                          {!entry.is_dir && (
                            <button
                              type="button"
                              disabled={isDownloading}
                              onClick={() => handleDownload(entry, !isAndroid)}
                              className="inline-flex h-8 w-8 items-center justify-center rounded-full border border-slate-200 bg-white text-slate-600 transition hover:bg-blue-50 hover:text-blue-600 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-blue-500/15 dark:hover:text-blue-400"
                              title={isAndroid ? "Download" : "Download & open"}
                              aria-label={`Download ${entry.name}`}
                            >
                              {isDownloading ? (
                                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                              ) : isAndroid ? (
                                <Download className="h-3.5 w-3.5" />
                              ) : (
                                <ExternalLink className="h-3.5 w-3.5" />
                              )}
                            </button>
                          )}
                          <button
                            type="button"
                            onClick={() => setConfirmDelete(entry)}
                            className="inline-flex h-8 w-8 items-center justify-center rounded-full text-slate-400 transition hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-500/15 dark:hover:text-rose-400"
                            title="Delete"
                            aria-label={`Delete ${entry.name}`}
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}
        </section>
      )}

      {/* SHARE THIS DEVICE (HOST) TAB */}
      {tab === "host" && (
        <section className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="mb-5 flex items-start justify-between gap-3">
            <div>
              <h2 className="text-xl font-bold text-slate-900 dark:text-white">
                Share This Device&apos;s Files
              </h2>
              <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                Let another Beamshare device or Windows File Explorer browse and stream files over local Wi-Fi or hotspot.
              </p>
            </div>
            <div
              className={`flex h-11 w-11 shrink-0 items-center justify-center rounded-2xl ${
                serverStatus?.running
                  ? "bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400"
                  : "bg-slate-100 text-slate-500 dark:bg-slate-800 dark:text-slate-400"
              }`}
            >
              <Server className="h-5 w-5" />
            </div>
          </div>

          <div className="space-y-4">
            <div>
              <label className="mb-1.5 block text-xs font-semibold uppercase tracking-wide text-slate-500 dark:text-slate-400">
                Shared Root Folder
              </label>
              <div className="flex gap-2">
                <input
                  type="text"
                  value={hostRoot}
                  disabled={Boolean(serverStatus?.running)}
                  onChange={(e) => setHostRoot(e.target.value)}
                  placeholder={isAndroid ? "/storage/emulated/0" : "Folder path"}
                  className="min-w-0 flex-1 rounded-2xl border border-slate-200 bg-slate-50 px-3.5 py-2.5 font-mono text-xs text-slate-900 outline-none focus:border-blue-500 disabled:opacity-60 dark:border-slate-700 dark:bg-slate-800 dark:text-white"
                />
                {!isAndroid ? (
                  <button
                    type="button"
                    disabled={Boolean(serverStatus?.running)}
                    onClick={async () => {
                      const picked = await pickDownloadFolder();
                      if (picked) setHostRoot(picked);
                    }}
                    className="inline-flex shrink-0 items-center gap-1.5 rounded-2xl border border-slate-200 bg-white px-3.5 py-2 text-xs font-semibold text-slate-700 hover:bg-slate-50 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                  >
                    <FolderOpen className="h-4 w-4" />
                    Browse
                  </button>
                ) : (
                  <button
                    type="button"
                    disabled={Boolean(serverStatus?.running)}
                    onClick={() => setHostRoot("/storage/emulated/0")}
                    className="shrink-0 rounded-2xl border border-slate-200 bg-white px-3 py-2 text-xs font-semibold text-slate-700 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                  >
                    Default
                  </button>
                )}
              </div>
            </div>

            <div className="max-w-[160px]">
              <label className="mb-1.5 block text-xs font-semibold uppercase tracking-wide text-slate-500 dark:text-slate-400">
                Port
              </label>
              <input
                type="number"
                min={1024}
                max={65535}
                disabled={Boolean(serverStatus?.running)}
                value={hostPort}
                onChange={(e) => setHostPort(e.target.value)}
                className="w-full rounded-2xl border border-slate-200 bg-slate-50 px-3.5 py-2.5 font-mono text-sm text-slate-900 outline-none focus:border-blue-500 disabled:opacity-60 dark:border-slate-700 dark:bg-slate-800 dark:text-white"
              />
            </div>

            {hostErr && (
              <div className="rounded-2xl border border-rose-200 bg-rose-50 px-4 py-3 text-xs font-medium text-rose-700 dark:border-rose-500/30 dark:bg-rose-500/10 dark:text-rose-300">
                {hostErr}
              </div>
            )}

            {serverStatus?.running ? (
              <div className="space-y-3 rounded-2xl border border-emerald-200 bg-emerald-50/70 p-4 dark:border-emerald-500/30 dark:bg-emerald-500/10">
                <div className="flex items-center gap-2 text-xs font-bold uppercase tracking-wider text-emerald-700 dark:text-emerald-300">
                  <span className="h-2 w-2 rounded-full bg-emerald-500" />
                  Live · Advertising {serverStatus.service_type}
                </div>

                <div className="grid gap-3 sm:grid-cols-2">
                  <div className="rounded-2xl bg-white p-3.5 shadow-xs dark:bg-slate-900">
                    <p className="text-[11px] font-semibold uppercase tracking-wide text-slate-400">
                      Local Address
                    </p>
                    <div className="mt-1 flex items-center justify-between gap-2">
                      <span className="truncate font-mono text-sm font-bold text-slate-900 dark:text-white">
                        {serverStatus.ip}:{serverStatus.port}
                      </span>
                      <button
                        type="button"
                        onClick={() => copyText(`${serverStatus.ip}:${serverStatus.port}`, "addr")}
                        className="rounded-full p-1.5 text-slate-500 hover:bg-slate-100 dark:hover:bg-slate-800"
                        aria-label="Copy address"
                      >
                        {copiedField === "addr" ? (
                          <Check className="h-4 w-4 text-emerald-500" />
                        ) : (
                          <Copy className="h-4 w-4" />
                        )}
                      </button>
                    </div>
                  </div>

                  <div className="rounded-2xl bg-white p-3.5 shadow-xs dark:bg-slate-900">
                    <p className="text-[11px] font-semibold uppercase tracking-wide text-slate-400">
                      Access PIN
                    </p>
                    <div className="mt-1 flex items-center justify-between gap-2">
                      <span className="font-mono text-2xl font-extrabold tracking-[0.2em] text-blue-600 dark:text-blue-400">
                        {serverStatus.pin}
                      </span>
                      <button
                        type="button"
                        onClick={() => copyText(serverStatus.pin, "pin")}
                        className="rounded-full p-1.5 text-slate-500 hover:bg-slate-100 dark:hover:bg-slate-800"
                        aria-label="Copy PIN"
                      >
                        {copiedField === "pin" ? (
                          <Check className="h-4 w-4 text-emerald-500" />
                        ) : (
                          <Copy className="h-4 w-4" />
                        )}
                      </button>
                    </div>
                  </div>
                </div>

                <div className="flex flex-wrap gap-2 pt-1">
                  <button
                    type="button"
                    disabled={hostBusy}
                    onClick={handleStopHost}
                    className="inline-flex items-center gap-2 rounded-full bg-rose-600 px-5 py-2.5 text-sm font-bold text-white transition hover:bg-rose-700 disabled:opacity-60"
                  >
                    <Square className="h-3.5 w-3.5 fill-current" />
                    Stop Sharing
                  </button>
                  <button
                    type="button"
                    disabled={hostBusy}
                    onClick={() => handleStartHost(true)}
                    className="inline-flex items-center gap-1.5 rounded-full border border-slate-200 bg-white px-4 py-2.5 text-xs font-semibold text-slate-700 transition hover:bg-slate-100 disabled:opacity-60 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
                  >
                    <RefreshCw className="h-3.5 w-3.5" />
                    New PIN
                  </button>
                </div>
              </div>
            ) : (
              <div className="flex flex-wrap items-center justify-between gap-3 pt-2">
                <p className="text-xs text-slate-500 dark:text-slate-400">
                  {isAndroid
                    ? "Requires 'All files access' permission in Android Settings to browse /storage/emulated/0."
                    : "A random 6-digit PIN will be generated when sharing starts."}
                </p>
                <button
                  type="button"
                  disabled={hostBusy}
                  onClick={() => handleStartHost(false)}
                  className="inline-flex items-center gap-2 rounded-full bg-blue-600 px-6 py-3 text-sm font-bold text-white shadow-md shadow-blue-600/25 transition hover:bg-blue-700 disabled:opacity-60"
                >
                  {hostBusy ? (
                    <Loader2 className="h-4 w-4 animate-spin" />
                  ) : (
                    <Server className="h-4 w-4" />
                  )}
                  Start Sharing
                </button>
              </div>
            )}
          </div>
        </section>
      )}

      {/* IN-APP MEDIA STREAMING MODAL */}
      {streamingEntry && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/80 p-4 backdrop-blur-sm"
          onClick={(e) => e.target === e.currentTarget && setStreamingEntry(null)}
        >
          <div className="w-full max-w-3xl overflow-hidden rounded-3xl border border-slate-700 bg-slate-900 text-white shadow-2xl">
            <div className="flex items-center justify-between gap-3 border-b border-slate-800 px-5 py-3.5">
              <div className="min-w-0">
                <p className="truncate text-sm font-bold">{streamingEntry.entry.name}</p>
                <p className="text-[11px] text-slate-400">
                  Live HTTP Range stream · {formatBytes(streamingEntry.entry.size)}
                </p>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <button
                  type="button"
                  onClick={() => handleDownload(streamingEntry.entry, !isAndroid)}
                  className="inline-flex items-center gap-1.5 rounded-full bg-slate-800 px-3 py-1.5 text-xs font-semibold text-slate-200 transition hover:bg-slate-700"
                >
                  <Download className="h-3.5 w-3.5" />
                  Save
                </button>
                <button
                  type="button"
                  onClick={() => setStreamingEntry(null)}
                  className="rounded-full p-1.5 text-slate-400 transition hover:bg-slate-800 hover:text-white"
                  aria-label="Close player"
                >
                  <X className="h-5 w-5" />
                </button>
              </div>
            </div>

            <div className="flex max-h-[75vh] items-center justify-center bg-black p-2">
              {streamingEntry.kind === "video" && (
                <video
                  key={streamingEntry.url}
                  src={streamingEntry.url}
                  controls
                  autoPlay
                  playsInline
                  className="max-h-[70vh] w-full rounded-xl"
                />
              )}
              {streamingEntry.kind === "audio" && (
                <div className="flex w-full flex-col items-center gap-5 px-6 py-10">
                  <div className="flex h-20 w-20 items-center justify-center rounded-3xl bg-pink-500/20 text-pink-400">
                    <FileAudio className="h-10 w-10" />
                  </div>
                  <audio
                    key={streamingEntry.url}
                    src={streamingEntry.url}
                    controls
                    autoPlay
                    className="w-full max-w-md"
                  />
                </div>
              )}
              {streamingEntry.kind === "image" && (
                <img
                  key={streamingEntry.url}
                  src={streamingEntry.url}
                  alt={streamingEntry.entry.name}
                  className="max-h-[70vh] w-auto rounded-xl object-contain"
                />
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
