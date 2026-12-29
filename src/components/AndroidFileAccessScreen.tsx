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
  FileArchive,
  FileAudio,
  FileCode,
  FileImage,
  FileText,
  FileVideo,
  Folder,
  FolderInput,
  FolderOpen,
  HardDrive,
  Laptop,
  LayoutGrid,
  List,
  Loader2,
  MoreVertical,
  Package,
  Play,
  Radio,
  RefreshCw,
  Search,
  Server,
  ShieldAlert,
  Smartphone,
  Square,
  Trash2,
  Upload,
  Wifi,
  X,
} from "lucide-react";
import {
  buildStreamUrl,
  cancelExplorerTransfer,
  copyExplorerEntry,
  deleteExplorerEntry,
  disconnectExplorer,
  discoverExplorerDevices,
  downloadExplorerFile,
  formatBytes,
  formatEtaSeconds,
  getExplorerStreamToken,
  getFileServerStatus,
  isAndroidRuntime,
  isTauriRuntime,
  listExplorerFiles,
  moveExplorerEntry,
  openAllFilesAccess,
  openStreamUrl,
  pickDownloadFolder,
  pickRawUploadPaths,
  startFileServer,
  stopFileServer,
  subscribeExplorerProgress,
  uploadExplorerFiles,
} from "../api/beamshare";
import type {
  ExplorerDevice,
  ExplorerProgressEvent,
  FileServerStatus,
  RemoteFileEntry,
  SharedHistoryItem,
} from "../types";

type TabId = "browse" | "host";
type ViewMode = "grid" | "list";
type FileCategory = "folder" | "video" | "audio" | "image" | "pdf" | "archive" | "code" | "doc" | "apk" | "other";

const VIDEO_EXTS = new Set(["mp4", "mkv", "webm", "mov", "avi", "m4v", "3gp"]);
const AUDIO_EXTS = new Set(["mp3", "wav", "ogg", "flac", "m4a", "aac", "opus"]);
const IMAGE_EXTS = new Set(["jpg", "jpeg", "png", "gif", "webp", "bmp", "svg"]);
const ARCHIVE_EXTS = new Set(["zip", "rar", "7z", "tar", "gz", "bz2", "xz"]);
const CODE_EXTS = new Set(["rs", "ts", "tsx", "js", "jsx", "py", "kt", "java", "c", "cpp", "h", "go", "json", "yaml", "yml", "toml", "xml", "html", "css", "sh", "sql"]);
const DOC_EXTS = new Set(["doc", "docx", "txt", "md", "rtf", "odt", "xls", "xlsx", "csv", "ppt", "pptx"]);

function fileExt(name: string): string {
  const idx = name.lastIndexOf(".");
  return idx >= 0 ? name.slice(idx + 1).toLowerCase() : "";
}

function getFileCategory(entry: RemoteFileEntry): FileCategory {
  if (entry.is_dir) return "folder";
  const ext = fileExt(entry.name);
  if (VIDEO_EXTS.has(ext)) return "video";
  if (AUDIO_EXTS.has(ext)) return "audio";
  if (IMAGE_EXTS.has(ext)) return "image";
  if (ext === "pdf") return "pdf";
  if (ext === "apk") return "apk";
  if (ARCHIVE_EXTS.has(ext)) return "archive";
  if (CODE_EXTS.has(ext)) return "code";
  if (DOC_EXTS.has(ext)) return "doc";
  return "other";
}

function isMediaKind(entry: RemoteFileEntry): boolean {
  const c = getFileCategory(entry);
  return c === "video" || c === "audio" || c === "image";
}

function guessStreamMime(name: string): string {
  const ext = fileExt(name);
  const map: Record<string, string> = {
    mp4: "video/mp4",
    m4v: "video/mp4",
    mkv: "video/x-matroska",
    webm: "video/webm",
    mov: "video/quicktime",
    avi: "video/x-msvideo",
    "3gp": "video/3gpp",
    mp3: "audio/mpeg",
    wav: "audio/wav",
    ogg: "audio/ogg",
    flac: "audio/flac",
    m4a: "audio/mp4",
    aac: "audio/aac",
    opus: "audio/opus",
    jpg: "image/jpeg",
    jpeg: "image/jpeg",
    png: "image/png",
    gif: "image/gif",
    webp: "image/webp",
    bmp: "image/bmp",
    svg: "image/svg+xml",
    pdf: "application/pdf",
    txt: "text/plain",
  };
  return map[ext] || "*/*";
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

function DeviceKindIcon({ platform, className = "h-5 w-5" }: { platform?: string; className?: string }) {
  const p = (platform || "").toLowerCase();
  if (p.includes("windows") || p.includes("linux") || p.includes("mac")) {
    return <Laptop className={className} />;
  }
  return <Smartphone className={className} />;
}

function EntryIcon({ entry, className = "h-5 w-5" }: { entry: RemoteFileEntry; className?: string }) {
  const cat = getFileCategory(entry);
  if (cat === "folder") return <Folder className={`${className} text-amber-500`} />;
  if (cat === "video") return <FileVideo className={`${className} text-violet-500`} />;
  if (cat === "audio") return <FileAudio className={`${className} text-pink-500`} />;
  if (cat === "image") return <FileImage className={`${className} text-emerald-500`} />;
  if (cat === "pdf") return <FileText className={`${className} text-rose-500`} />;
  if (cat === "apk") return <Package className={`${className} text-emerald-600`} />;
  if (cat === "archive") return <FileArchive className={`${className} text-orange-500`} />;
  if (cat === "code") return <FileCode className={`${className} text-indigo-500`} />;
  if (cat === "doc") return <FileText className={`${className} text-sky-500`} />;
  return <FileIcon className={`${className} text-blue-500`} />;
}

function categoryStyle(cat: FileCategory): { bg: string; badge: string; label: string } {
  switch (cat) {
    case "folder":
      return { bg: "bg-amber-50 dark:bg-amber-500/15", badge: "bg-amber-100 text-amber-700 dark:bg-amber-500/25 dark:text-amber-300", label: "FOLDER" };
    case "video":
      return { bg: "bg-violet-50 dark:bg-violet-500/15", badge: "bg-violet-600 text-white", label: "VIDEO" };
    case "audio":
      return { bg: "bg-pink-50 dark:bg-pink-500/15", badge: "bg-pink-100 text-pink-700 dark:bg-pink-500/25 dark:text-pink-300", label: "AUDIO" };
    case "image":
      return { bg: "bg-emerald-50 dark:bg-emerald-500/15", badge: "bg-emerald-600 text-white", label: "IMAGE" };
    case "pdf":
      return { bg: "bg-rose-50 dark:bg-rose-500/15", badge: "bg-rose-600 text-white", label: "PDF" };
    case "apk":
      return { bg: "bg-emerald-50 dark:bg-emerald-500/15", badge: "bg-emerald-600 text-white", label: "APK" };
    case "archive":
      return { bg: "bg-orange-50 dark:bg-orange-500/15", badge: "bg-orange-100 text-orange-700 dark:bg-orange-500/25 dark:text-orange-300", label: "ZIP" };
    case "code":
      return { bg: "bg-indigo-50 dark:bg-indigo-500/15", badge: "bg-indigo-100 text-indigo-700 dark:bg-indigo-500/25 dark:text-indigo-300", label: "CODE" };
    case "doc":
      return { bg: "bg-sky-50 dark:bg-sky-500/15", badge: "bg-sky-100 text-sky-700 dark:bg-sky-500/25 dark:text-sky-300", label: "DOC" };
    default:
      return { bg: "bg-slate-100 dark:bg-slate-800", badge: "bg-slate-200 text-slate-700 dark:bg-slate-700 dark:text-slate-200", label: "FILE" };
  }
}

function FilePreviewThumb({
  entry,
  host,
  port,
  streamToken,
  large = false,
}: {
  entry: RemoteFileEntry;
  host: string;
  port: number;
  streamToken: string;
  large?: boolean;
}) {
  const [failed, setFailed] = useState(false);
  const cat = getFileCategory(entry);
  const ext = fileExt(entry.name).toUpperCase().slice(0, 6);
  const st = categoryStyle(cat);
  const canStreamPreview =
    isTauriRuntime() && streamToken.length > 0 && (cat === "image" || cat === "video");
  const url = canStreamPreview ? buildStreamUrl(host, port, entry.path, streamToken) : "";

  if (cat === "image" && canStreamPreview && !failed) {
    return (
      <div
        className={`relative overflow-hidden ${st.bg} ${
          large ? "h-28 w-full rounded-xl" : "h-11 w-11 shrink-0 rounded-xl"
        }`}
      >
        <img
          src={url}
          alt={entry.name}
          loading="lazy"
          onError={() => setFailed(true)}
          className="h-full w-full object-cover"
        />
        {large && (
          <span className="absolute bottom-1.5 left-1.5 rounded-md bg-slate-900/70 px-1.5 py-0.5 text-[9px] font-bold tracking-wider text-white">
            {ext || "IMG"}
          </span>
        )}
      </div>
    );
  }

  if (cat === "video" && canStreamPreview && !failed) {
    return (
      <div
        className={`relative overflow-hidden bg-slate-900 ${
          large ? "h-28 w-full rounded-xl" : "h-11 w-11 shrink-0 rounded-xl"
        }`}
      >
        <video
          src={`${url}#t=0.5`}
          preload="metadata"
          muted
          playsInline
          onError={() => setFailed(true)}
          className="h-full w-full object-cover opacity-90"
        />
        <div className="absolute inset-0 flex items-center justify-center bg-black/20">
          <div
            className={`flex items-center justify-center rounded-full bg-white/90 text-violet-700 shadow ${
              large ? "h-9 w-9" : "h-5 w-5"
            }`}
          >
            <Play className={large ? "h-4 w-4 fill-current pl-0.5" : "h-2.5 w-2.5 fill-current"} />
          </div>
        </div>
        {large && (
          <span className="absolute bottom-1.5 left-1.5 rounded-md bg-violet-600/90 px-1.5 py-0.5 text-[9px] font-bold tracking-wider text-white">
            {ext || "VIDEO"}
          </span>
        )}
      </div>
    );
  }

  return (
    <div
      className={`relative flex flex-col items-center justify-center gap-1.5 ${st.bg} ${
        large ? "h-28 w-full rounded-xl" : "h-11 w-11 shrink-0 rounded-xl"
      }`}
    >
      <EntryIcon entry={entry} className={large ? "h-9 w-9" : "h-5 w-5"} />
      {large && !entry.is_dir && (
        <span className={`rounded-md px-1.5 py-0.5 text-[9px] font-bold tracking-wider ${st.badge}`}>
          {ext || st.label}
        </span>
      )}
    </div>
  );
}

function CircularProgress({ percent }: { percent: number | null }) {
  const r = 42;
  const circ = 2 * Math.PI * r;
  const clamped = percent == null ? 25 : Math.max(0, Math.min(100, percent));
  const offset = circ - (clamped / 100) * circ;
  return (
    <div className="relative flex h-28 w-28 items-center justify-center">
      <svg
        className={`h-28 w-28 -rotate-90 ${percent == null ? "animate-spin" : ""}`}
        viewBox="0 0 100 100"
      >
        <circle
          cx="50"
          cy="50"
          r={r}
          fill="none"
          stroke="currentColor"
          strokeWidth="8"
          className="text-slate-200 dark:text-slate-700"
        />
        <circle
          cx="50"
          cy="50"
          r={r}
          fill="none"
          stroke="currentColor"
          strokeWidth="8"
          strokeLinecap="round"
          strokeDasharray={circ}
          strokeDashoffset={offset}
          className="text-blue-600 transition-all duration-150 dark:text-blue-400"
        />
      </svg>
      <span className="absolute font-mono text-lg font-extrabold text-slate-900 dark:text-white">
        {percent == null ? "…" : `${Math.round(clamped)}%`}
      </span>
    </div>
  );
}

export function AndroidFileAccessScreen({
  onBack,
  onNotify,
  onServerStatusChange,
  onRecordHistory,
}: {
  onBack: () => void;
  onNotify: (title: string, body?: string, level?: "info" | "success" | "warning" | "error") => void;
  onServerStatusChange?: (running: boolean) => void;
  onRecordHistory?: (entries: Omit<SharedHistoryItem, "id" | "completed_at_ms">[]) => void;
}) {
  const isAndroid = isAndroidRuntime();
  const [tab, setTab] = useState<TabId>("browse");
  const [viewMode, setViewMode] = useState<ViewMode>("grid");

  // --- Client / Browser & Stream state ---
  const [devices, setDevices] = useState<ExplorerDevice[]>([]);
  const [host, setHost] = useState("");
  const [port, setPort] = useState("8080");
  const [pin, setPin] = useState("");
  const [showPin, setShowPin] = useState(false);

  const [connected, setConnected] = useState(false);
  const [connectedLabel, setConnectedLabel] = useState("");
  const [connectedPlatform, setConnectedPlatform] = useState("");
  const [streamToken, setStreamToken] = useState("");
  const [currentPath, setCurrentPath] = useState("");
  const [entries, setEntries] = useState<RemoteFileEntry[]>([]);
  const [filterQuery, setFilterQuery] = useState("");
  const [busy, setBusy] = useState(false);
  const [clientErr, setClientErr] = useState<string | null>(null);

  // Action menu & dialogs
  const [actionEntry, setActionEntry] = useState<RemoteFileEntry | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<RemoteFileEntry | null>(null);
  const [folderPicker, setFolderPicker] = useState<{
    mode: "move" | "copy";
    item: RemoteFileEntry;
    path: string;
    folders: RemoteFileEntry[];
    loading: boolean;
  } | null>(null);
  const [opBusy, setOpBusy] = useState(false);

  // Upload & Stream/Download live progress popups
  const [activeTransfer, setActiveTransfer] = useState<ExplorerProgressEvent | null>(null);
  const [streamPreview, setStreamPreview] = useState<{
    entry: RemoteFileEntry;
    url: string;
    mime: string;
    kind: "video" | "audio" | "image" | "pdf";
    error?: string;
  } | null>(null);

  // --- Host / Share This Device state ---
  const [serverStatus, setServerStatus] = useState<FileServerStatus | null>(null);
  const [hostRoot, setHostRoot] = useState(isAndroid ? "/storage/emulated/0" : "");
  const [hostPort, setHostPort] = useState("8080");
  const [hostBusy, setHostBusy] = useState(false);
  const [hostErr, setHostErr] = useState<string | null>(null);
  const [copiedField, setCopiedField] = useState<"addr" | "pin" | null>(null);

  const copyTimerRef = useRef<number | null>(null);
  const activeTidRef = useRef<string | null>(null);
  const closedTidsRef = useRef<Set<string>>(new Set());

  const markTidClosed = useCallback((tid: string) => {
    closedTidsRef.current.add(tid);
    if (closedTidsRef.current.size > 60) {
      const first = closedTidsRef.current.values().next().value;
      if (first) closedTidsRef.current.delete(first);
    }
    if (activeTidRef.current === tid) {
      activeTidRef.current = null;
    }
    setActiveTransfer((prev) => (prev && prev.transfer_id === tid ? null : prev));
  }, []);

  // Subscribe to Rust upload/download progress events (never resurrect closed/cancelled popups)
  useEffect(() => {
    let unsub: (() => void) | undefined;
    subscribeExplorerProgress((ev) => {
      if (closedTidsRef.current.has(ev.transfer_id)) return;
      if (ev.done) {
        markTidClosed(ev.transfer_id);
        return;
      }
      if (activeTidRef.current !== ev.transfer_id) return;
      setActiveTransfer(ev);
    }).then((fn) => {
      unsub = fn;
    });
    return () => {
      if (unsub) unsub();
    };
  }, [markTidClosed]);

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

  // Load host file server status & poll every 2s so connection status hides IP/PIN live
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
    const timer = window.setInterval(loadHostStatus, 2000);
    return () => window.clearInterval(timer);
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

  async function handleConnect(
    e?: React.FormEvent,
    overrideHost?: string,
    overridePort?: number,
    label?: string,
    platform?: string
  ) {
    if (e) e.preventDefault();
    const targetHost = (overrideHost ?? host).trim();
    const targetPort = overridePort ?? parsedPort;
    const targetPin = pin.trim();

    if (!targetHost) {
      setClientErr("Select a discovered device or enter its local IP address.");
      return;
    }
    if (targetPin.length < 4) {
      setClientErr("Enter the 6-digit PIN shown on the other device.");
      return;
    }

    setHost(targetHost);
    setPort(String(targetPort));
    setClientErr(null);
    setActionEntry(null);
    setConfirmDelete(null);

    try {
      await fetchDir(targetHost, targetPort, targetPin, "");
      setConnected(true);
      setConnectedLabel(label || "Remote Device");
      setConnectedPlatform(platform || "");
      // Fetch session token so folder image/video thumbnails load cleanly without PIN in URLs.
      getExplorerStreamToken(targetHost, targetPort, targetPin)
        .then((tok) => setStreamToken(tok))
        .catch(() => setStreamToken(""));
      onNotify("Connected", "File access is ready", "success");
    } catch {
      setConnected(false);
    }
  }

  async function handleDisconnect() {
    const tid = activeTidRef.current || activeTransfer?.transfer_id;
    if (tid) {
      markTidClosed(tid);
      await cancelExplorerTransfer(tid).catch(() => {});
    }
    await disconnectExplorer(host, parsedPort, pin.trim());
    setConnected(false);
    setConnectedLabel("");
    setConnectedPlatform("");
    setStreamToken("");
    setStreamPreview(null);
    setEntries([]);
    setCurrentPath("");
    setActionEntry(null);
    setConfirmDelete(null);
    setFolderPicker(null);
    setClientErr(null);
    setFilterQuery("");
  }

  async function handleCancelActiveTransfer() {
    const tid = activeTidRef.current || activeTransfer?.transfer_id;
    // Always dismiss the popup immediately so manual Cancel/X can never get stuck.
    if (tid) {
      markTidClosed(tid);
      await cancelExplorerTransfer(tid).catch(() => {});
    } else {
      activeTidRef.current = null;
      setActiveTransfer(null);
    }
  }

  async function handleStreamOrSave(entry: RemoteFileEntry, mode: "stream" | "save") {
    setActionEntry(null);
    setClientErr(null);
    const tid = `dl-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;

    if (mode === "stream") {
      try {
        let tok = streamToken;
        if (!tok) {
          tok = await getExplorerStreamToken(host, parsedPort, pin.trim());
          setStreamToken(tok);
        }
        if (!tok) {
          throw new Error("Could not initialize direct stream session.");
        }
        const url = buildStreamUrl(host, parsedPort, entry.path, tok);
        const mime = guessStreamMime(entry.name);
        const cat = getFileCategory(entry);

        onRecordHistory?.([
          {
            transfer_id: tid,
            direction: "stream",
            peer_name: connectedLabel || "Remote Device",
            file_name: entry.name,
            size: entry.size,
            sha256_verified: false,
            saved_path: entry.path,
          },
        ]);

        if (cat === "video" || cat === "audio" || cat === "image" || (cat === "pdf" && !isAndroid)) {
          setStreamPreview({ entry, url, mime, kind: cat });
        } else {
          await openStreamUrl(url, mime);
          onNotify("Streaming directly", entry.name, "success");
        }
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setClientErr(msg);
        onNotify("Could not stream file", msg, "error");
      }
      return;
    }

    activeTidRef.current = tid;
    setActiveTransfer({
      transfer_id: tid,
      kind: "download",
      file_name: entry.name,
      file_index: 1,
      total_files: 1,
      bytes: 0,
      total_bytes: entry.size,
      speed_bps: 0,
      eta_secs: null,
      done: false,
      cancelled: false,
    });

    try {
      const saved = await downloadExplorerFile(
        host,
        parsedPort,
        pin.trim(),
        entry.path,
        entry.name,
        !isAndroid,
        { transferId: tid, destMode: mode }
      );
      markTidClosed(tid);
      onRecordHistory?.([
        {
          transfer_id: tid,
          direction: "download",
          peer_name: connectedLabel || "Remote Device",
          file_name: entry.name,
          size: entry.size,
          sha256_verified: false,
          saved_path: saved,
        },
      ]);
      onNotify("File saved", saved, "success");
    } catch (e) {
      markTidClosed(tid);
      const msg = e instanceof Error ? e.message : String(e);
      if (/cancel/i.test(msg)) {
        onNotify("Cancelled", entry.name, "warning");
      } else {
        setClientErr(msg);
        onNotify("Download failed", msg, "error");
      }
    } finally {
      markTidClosed(tid);
    }
  }

  async function handleUpload() {
    setClientErr(null);
    let tid = "";
    try {
      const paths = await pickRawUploadPaths();
      if (paths.length === 0) return;

      tid = `ul-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      activeTidRef.current = tid;
      setActiveTransfer({
        transfer_id: tid,
        kind: "upload",
        file_name: paths.length === 1 ? paths[0].split(/[\\/]/).pop() || "File" : `${paths.length} files`,
        file_index: 1,
        total_files: paths.length,
        bytes: 0,
        total_bytes: 0,
        speed_bps: 0,
        eta_secs: null,
        done: false,
        cancelled: false,
      });

      const uploadedFiles = await uploadExplorerFiles(
        host,
        parsedPort,
        pin.trim(),
        currentPath,
        paths,
        tid
      );
      markTidClosed(tid);
      if (uploadedFiles.length > 0) {
        onRecordHistory?.(
          uploadedFiles.map((f) => ({
            transfer_id: tid,
            direction: "upload" as const,
            peer_name: connectedLabel || "Remote Device",
            file_name: f.name,
            size: f.size,
            sha256_verified: false,
            saved_path: currentPath ? `/${currentPath}` : "/",
          }))
        );
      }
      onNotify(
        "Upload complete",
        `${uploadedFiles.length} file${uploadedFiles.length === 1 ? "" : "s"} uploaded`,
        "success"
      );
      await fetchDir(host, parsedPort, pin.trim(), currentPath);
    } catch (e) {
      if (tid) markTidClosed(tid);
      const msg = e instanceof Error ? e.message : String(e);
      if (/cancel/i.test(msg)) {
        onNotify("Upload cancelled", "Incomplete data cleaned up", "warning");
      } else {
        setClientErr(msg);
        onNotify("Upload failed", msg, "error");
      }
    } finally {
      if (tid) {
        markTidClosed(tid);
      } else {
        activeTidRef.current = null;
        setActiveTransfer(null);
      }
    }
  }

  async function openFolderPicker(mode: "move" | "copy", item: RemoteFileEntry) {
    setActionEntry(null);
    setFolderPicker({ mode, item, path: currentPath, folders: [], loading: true });
    try {
      const list = await listExplorerFiles(host, parsedPort, pin.trim(), currentPath);
      setFolderPicker({
        mode,
        item,
        path: currentPath,
        folders: list.filter((e) => e.is_dir && e.path !== item.path),
        loading: false,
      });
    } catch (e) {
      setFolderPicker(null);
      setClientErr(e instanceof Error ? e.message : String(e));
    }
  }

  async function navigateFolderPicker(nextPath: string) {
    if (!folderPicker) return;
    setFolderPicker({ ...folderPicker, loading: true });
    try {
      const list = await listExplorerFiles(host, parsedPort, pin.trim(), nextPath);
      setFolderPicker({
        ...folderPicker,
        path: nextPath,
        folders: list.filter((e) => e.is_dir && e.path !== folderPicker.item.path),
        loading: false,
      });
    } catch (e) {
      setClientErr(e instanceof Error ? e.message : String(e));
      setFolderPicker({ ...folderPicker, loading: false });
    }
  }

  async function confirmMoveOrCopy() {
    if (!folderPicker) return;
    setOpBusy(true);
    setClientErr(null);
    const destDisplay = folderPicker.path ? `/${folderPicker.path}` : "/";
    try {
      if (folderPicker.mode === "move") {
        await moveExplorerEntry(host, parsedPort, pin.trim(), folderPicker.item.path, folderPicker.path);
        onNotify("Moved", `${folderPicker.item.name} → ${destDisplay}`, "success");
      } else {
        await copyExplorerEntry(host, parsedPort, pin.trim(), folderPicker.item.path, folderPicker.path);
        onNotify("Copied", `${folderPicker.item.name} → ${destDisplay}`, "success");
      }
      onRecordHistory?.([
        {
          transfer_id: `${folderPicker.mode}-${Date.now()}`,
          direction: folderPicker.mode,
          peer_name: connectedLabel || "Remote Device",
          file_name: folderPicker.item.name,
          size: folderPicker.item.is_dir ? 0 : folderPicker.item.size,
          sha256_verified: false,
          saved_path: destDisplay,
        },
      ]);
      setFolderPicker(null);
      await fetchDir(host, parsedPort, pin.trim(), currentPath);
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setClientErr(msg);
      onNotify(folderPicker.mode === "move" ? "Move failed" : "Copy failed", msg, "error");
    } finally {
      setOpBusy(false);
    }
  }

  async function handleDeleteConfirmed(entry: RemoteFileEntry) {
    setConfirmDelete(null);
    setActionEntry(null);
    setClientErr(null);
    try {
      await deleteExplorerEntry(host, parsedPort, pin.trim(), entry.path);
      onNotify("Removed", entry.name, "success");
      await fetchDir(host, parsedPort, pin.trim(), currentPath);
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setClientErr(msg);
      onNotify("Remove failed", msg, "error");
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
      onNotify("Server stopped", undefined, "info");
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

  const pickerCrumbs = useMemo(() => {
    if (!folderPicker || !folderPicker.path) return [];
    const parts = folderPicker.path.split("/").filter(Boolean);
    return parts.map((name, idx) => ({
      name,
      path: parts.slice(0, idx + 1).join("/"),
    }));
  }, [folderPicker]);

  const parentPath = breadcrumbs.length > 1 ? breadcrumbs[breadcrumbs.length - 2].path : "";

  const visibleEntries = useMemo(() => {
    const q = filterQuery.trim().toLowerCase();
    if (!q) return entries;
    return entries.filter((e) => e.name.toLowerCase().includes(q));
  }, [entries, filterQuery]);

  const progressPct =
    activeTransfer && activeTransfer.total_bytes > 0
      ? Math.min(100, (activeTransfer.bytes / activeTransfer.total_bytes) * 100)
      : null;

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
                  File Browser &amp; Streaming
                </h2>
                <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                  Browse folders, move/copy/remove files at high speed, upload with live progress, and load videos or images straight into your default media player — offline over Wi-Fi or hotspot.
                </p>
              </div>

              {!isTauriRuntime() && (
                <div className="rounded-2xl border border-amber-200 bg-amber-50 px-4 py-3 text-xs text-amber-800 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
                  UI preview mode — open the installed Beamshare desktop or Android app to connect over your local network.
                </div>
              )}

              {/* Discovered devices */}
              <div>
                <div className="mb-2.5 flex items-center justify-between">
                  <span className="text-xs font-semibold uppercase tracking-wider text-slate-400">
                    Nearby Devices (_phonestream._tcp)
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
                      Open <strong>Share This Device</strong> (or <strong>PhoneStream</strong>) on the other device and tap <strong>Start Sharing</strong>. You can also enter the IP manually below.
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
                              handleConnect(undefined, dev.host, dev.port, dev.name, dev.platform);
                            }
                          }}
                          className={`flex items-center gap-3 rounded-2xl border p-3.5 text-left transition ${
                            selected
                              ? "border-blue-500 bg-blue-50/70 dark:bg-blue-500/15"
                              : "border-slate-200 bg-slate-50 hover:border-blue-400 dark:border-slate-700 dark:bg-slate-800/70"
                          }`}
                        >
                          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-white text-blue-600 shadow-xs dark:bg-slate-900 dark:text-blue-400">
                            <DeviceKindIcon platform={dev.platform} />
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
                      Device IP Address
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
                        placeholder="Enter PIN shown on host device"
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
                  Address and PIN are hidden automatically once connected. Use only on trusted Wi-Fi or your personal mobile hotspot.
                </p>
              </form>
            </div>
          ) : (
            <div className="space-y-4">
              {/* Connected toolbar — NO address or PIN shown! */}
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-100 pb-3 dark:border-slate-800">
                <div className="flex items-center gap-2.5">
                  <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400">
                    <DeviceKindIcon platform={connectedPlatform} className="h-4 w-4" />
                  </div>
                  <div>
                    <p className="text-sm font-bold text-slate-900 dark:text-white">
                      {connectedLabel}
                    </p>
                    <p className="inline-flex items-center gap-1.5 text-[11px] font-semibold text-emerald-600 dark:text-emerald-400">
                      <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                      Connected
                    </p>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  <div className="inline-flex rounded-full border border-slate-200 bg-slate-100 p-0.5 dark:border-slate-700 dark:bg-slate-800">
                    <button
                      type="button"
                      onClick={() => setViewMode("grid")}
                      className={`inline-flex h-7 w-7 items-center justify-center rounded-full transition ${
                        viewMode === "grid"
                          ? "bg-white text-slate-900 shadow-xs dark:bg-slate-900 dark:text-white"
                          : "text-slate-500 hover:text-slate-900 dark:text-slate-400 dark:hover:text-white"
                      }`}
                      aria-label="Preview grid view"
                      title="Grid previews"
                    >
                      <LayoutGrid className="h-3.5 w-3.5" />
                    </button>
                    <button
                      type="button"
                      onClick={() => setViewMode("list")}
                      className={`inline-flex h-7 w-7 items-center justify-center rounded-full transition ${
                        viewMode === "list"
                          ? "bg-white text-slate-900 shadow-xs dark:bg-slate-900 dark:text-white"
                          : "text-slate-500 hover:text-slate-900 dark:text-slate-400 dark:hover:text-white"
                      }`}
                      aria-label="List view"
                      title="List view"
                    >
                      <List className="h-3.5 w-3.5" />
                    </button>
                  </div>
                  <button
                    type="button"
                    disabled={Boolean(activeTransfer)}
                    onClick={handleUpload}
                    className="inline-flex items-center gap-1.5 rounded-full bg-blue-600 px-3.5 py-1.5 text-xs font-semibold text-white transition hover:bg-blue-700 disabled:opacity-60"
                  >
                    <Upload className="h-3.5 w-3.5" />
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
                    className="rounded-full bg-rose-600 px-4 py-1.5 text-xs font-bold text-white transition hover:bg-rose-700"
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
                    Root
                  </button>
                  {breadcrumbs.map((crumb, idx) => (
                    <div key={crumb.path} className="inline-flex items-center gap-1">
                      <ChevronRight className="h-3.5 w-3.5 text-slate-400" />
                      <button
                        type="button"
                        onClick={() => fetchDir(host, parsedPort, pin.trim(), crumb.path).catch(() => {})}
                        className={`max-w-[160px] truncate rounded-full px-2.5 py-1 font-semibold transition ${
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

                <div className="relative sm:w-48">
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
                    Remove <strong>{confirmDelete.name}</strong>
                    {confirmDelete.is_dir ? " (empty folder)" : ""}?
                  </span>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      onClick={() => handleDeleteConfirmed(confirmDelete)}
                      className="rounded-full bg-rose-600 px-3 py-1 font-semibold text-white hover:bg-rose-700"
                    >
                      Remove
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

              {/* Entries Grid (with visual previews) or List */}
              {busy && entries.length === 0 ? (
                <div className="flex items-center justify-center py-12 text-slate-500">
                  <Loader2 className="mr-2 h-5 w-5 animate-spin" />
                  Loading folder…
                </div>
              ) : visibleEntries.length === 0 ? (
                <div className="rounded-2xl border border-dashed border-slate-200 bg-slate-50/70 px-4 py-10 text-center text-sm text-slate-500 dark:border-slate-700 dark:bg-slate-800/40 dark:text-slate-400">
                  <p className="font-medium text-slate-700 dark:text-slate-300">
                    {filterQuery ? "No matching items in this folder." : "No files visible in this folder."}
                  </p>
                  {!filterQuery && (
                    <p className="mx-auto mt-1.5 max-w-md text-xs text-slate-400 dark:text-slate-500">
                      If you are browsing an Android phone and folders look empty, open <strong>Share This Device</strong> on that phone and grant <strong>All files access</strong> in Android Settings.
                    </p>
                  )}
                </div>
              ) : viewMode === "grid" ? (
                <div
                  className={`${
                    isAndroid
                      ? "max-h-[460px] grid-cols-2"
                      : "max-h-[62vh] grid-cols-2 sm:grid-cols-3 lg:grid-cols-4 xl:grid-cols-5"
                  } grid gap-3 overflow-y-auto pr-1`}
                >
                  {visibleEntries.map((entry) => (
                    <div
                      key={entry.path}
                      className="group relative flex flex-col rounded-2xl border border-slate-200/80 bg-slate-50 p-2.5 transition hover:border-blue-300 hover:bg-white dark:border-slate-800 dark:bg-slate-800/60 dark:hover:border-blue-500/40 dark:hover:bg-slate-800"
                    >
                      <button
                        type="button"
                        onClick={() => {
                          if (entry.is_dir) {
                            fetchDir(host, parsedPort, pin.trim(), entry.path).catch(() => {});
                          } else {
                            setActionEntry(entry);
                          }
                        }}
                        className="w-full text-left"
                      >
                        <FilePreviewThumb
                          entry={entry}
                          host={host}
                          port={parsedPort}
                          streamToken={streamToken}
                          large
                        />
                      </button>

                      <div className="mt-2 flex items-start justify-between gap-1">
                        <button
                          type="button"
                          onClick={() => {
                            if (entry.is_dir) {
                              fetchDir(host, parsedPort, pin.trim(), entry.path).catch(() => {});
                            } else {
                              setActionEntry(entry);
                            }
                          }}
                          className="min-w-0 flex-1 text-left"
                        >
                          <p className="truncate text-xs font-semibold text-slate-900 dark:text-white">
                            {entry.name}
                          </p>
                          <p className="truncate text-[10px] text-slate-500 dark:text-slate-400">
                            {entry.is_dir ? "Folder" : formatBytes(entry.size)}
                          </p>
                        </button>
                        <button
                          type="button"
                          onClick={() => setActionEntry(entry)}
                          className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-slate-500 transition hover:bg-slate-200/80 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-700 dark:hover:text-white"
                          aria-label={`Options for ${entry.name}`}
                          title="Options"
                        >
                          <MoreVertical className="h-4 w-4" />
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              ) : (
                <div className={`${isAndroid ? "max-h-[460px]" : "max-h-[62vh]"} space-y-2 overflow-y-auto pr-1`}>
                  {visibleEntries.map((entry) => (
                    <div
                      key={entry.path}
                      className="flex items-center gap-3 rounded-2xl border border-slate-200/80 bg-slate-50 p-2.5 transition hover:border-blue-300 dark:border-slate-800 dark:bg-slate-800/60 dark:hover:border-blue-500/40"
                    >
                      <button
                        type="button"
                        onClick={() => {
                          if (entry.is_dir) {
                            fetchDir(host, parsedPort, pin.trim(), entry.path).catch(() => {});
                          } else {
                            setActionEntry(entry);
                          }
                        }}
                        className="flex min-w-0 flex-1 items-center gap-3 text-left"
                      >
                        <FilePreviewThumb
                          entry={entry}
                          host={host}
                          port={parsedPort}
                          streamToken={streamToken}
                        />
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

                      <button
                        type="button"
                        onClick={() => setActionEntry(entry)}
                        className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-full border border-slate-200 bg-white text-slate-600 transition hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-700"
                        aria-label={`Options for ${entry.name}`}
                        title="Options"
                      >
                        <MoreVertical className="h-4 w-4" />
                      </button>
                    </div>
                  ))}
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
                Let another Beamshare or PhoneStream device browse, stream, move, copy, upload, and manage files over local Wi-Fi or hotspot.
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

          {isAndroid && serverStatus && !serverStatus.all_files_access && (
            <div className="mb-4 flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-amber-300 bg-amber-50 p-4 text-xs text-amber-900 dark:border-amber-500/40 dark:bg-amber-500/15 dark:text-amber-100">
              <div className="flex min-w-0 flex-1 items-start gap-2.5">
                <ShieldAlert className="mt-0.5 h-5 w-5 shrink-0 text-amber-600 dark:text-amber-400" />
                <div>
                  <p className="font-bold">All Files Access Required</p>
                  <p className="mt-0.5 opacity-90">
                    Without this permission, Android hides files inside folders (making them appear empty on PC).
                  </p>
                </div>
              </div>
              <button
                type="button"
                onClick={() => openAllFilesAccess()}
                className="shrink-0 rounded-full bg-amber-600 px-4 py-2 font-bold text-white transition hover:bg-amber-700"
              >
                Open Settings
              </button>
            </div>
          )}

          {serverStatus?.running && serverStatus.client_connected ? (
            /* HIDE connection address & PIN completely once connected! */
            <div className="space-y-4 rounded-2xl border border-emerald-200 bg-emerald-50/70 p-6 text-center dark:border-emerald-500/30 dark:bg-emerald-500/10">
              <div className="mx-auto flex h-14 w-14 items-center justify-center rounded-full bg-emerald-500 text-white shadow-md shadow-emerald-500/30">
                <Check className="h-7 w-7" />
              </div>
              <div>
                <p className="text-lg font-bold text-emerald-900 dark:text-emerald-200">
                  Connected — File Sharing Active
                </p>
                <p className="mt-1 text-xs text-emerald-700 dark:text-emerald-300/90">
                  Connection address and PIN are hidden for privacy while a device is connected.
                </p>
              </div>
              <button
                type="button"
                disabled={hostBusy}
                onClick={handleStopHost}
                className="inline-flex items-center gap-2 rounded-full bg-rose-600 px-6 py-3 text-sm font-bold text-white shadow-sm transition hover:bg-rose-700 disabled:opacity-60"
              >
                <Square className="h-3.5 w-3.5 fill-current" />
                Stop Server
              </button>
            </div>
          ) : (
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
                    Waiting for device · {serverStatus.service_type}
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
                      Stop Server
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
                    Address and PIN hide automatically once another device connects.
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
          )}
        </section>
      )}

      {/* WINDOWS FILE EXPLORER-STYLE ACTION MENU MODAL */}
      {actionEntry && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/50 p-4 backdrop-blur-xs"
          onClick={(e) => e.target === e.currentTarget && setActionEntry(null)}
        >
          <div className="w-full max-w-sm rounded-3xl border border-slate-200 bg-white p-5 shadow-2xl dark:border-slate-700 dark:bg-slate-900">
            <div className="mb-4 flex items-start gap-3">
              <div className="flex h-11 w-11 shrink-0 items-center justify-center rounded-2xl bg-slate-100 dark:bg-slate-800">
                <EntryIcon entry={actionEntry} />
              </div>
              <div className="min-w-0 flex-1">
                <p className="break-all text-sm font-bold text-slate-900 dark:text-white">
                  {actionEntry.name}
                </p>
                <p className="text-xs text-slate-500 dark:text-slate-400">
                  {actionEntry.is_dir ? "Folder" : formatBytes(actionEntry.size)}
                  {actionEntry.modified_timestamp > 0
                    ? ` · ${formatModified(actionEntry.modified_timestamp)}`
                    : ""}
                </p>
              </div>
              <button
                type="button"
                onClick={() => setActionEntry(null)}
                className="rounded-full p-1.5 text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800"
                aria-label="Close options"
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            <div className="space-y-1.5">
              {!actionEntry.is_dir && (
                <>
                  <button
                    type="button"
                    onClick={() => handleStreamOrSave(actionEntry, "stream")}
                    className="flex w-full items-center gap-3 rounded-2xl bg-violet-600 px-4 py-3 text-sm font-bold text-white transition hover:bg-violet-700"
                  >
                    <Play className="h-4 w-4 fill-current" />
                    {isMediaKind(actionEntry) ? "Stream (Direct — No Copy)" : "Open Directly (No Copy)"}
                  </button>
                  <button
                    type="button"
                    onClick={() => handleStreamOrSave(actionEntry, "save")}
                    className="flex w-full items-center gap-3 rounded-2xl bg-slate-100 px-4 py-2.5 text-sm font-semibold text-slate-800 transition hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-100 dark:hover:bg-slate-700"
                  >
                    {isAndroid ? <Download className="h-4 w-4" /> : <ExternalLink className="h-4 w-4" />}
                    Download Copy
                  </button>
                </>
              )}
              <button
                type="button"
                onClick={() => openFolderPicker("move", actionEntry)}
                className="flex w-full items-center gap-3 rounded-2xl bg-slate-100 px-4 py-2.5 text-sm font-semibold text-slate-800 transition hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-100 dark:hover:bg-slate-700"
              >
                <FolderInput className="h-4 w-4 text-blue-600 dark:text-blue-400" />
                Move to… (Instant)
              </button>
              <button
                type="button"
                onClick={() => openFolderPicker("copy", actionEntry)}
                className="flex w-full items-center gap-3 rounded-2xl bg-slate-100 px-4 py-2.5 text-sm font-semibold text-slate-800 transition hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-100 dark:hover:bg-slate-700"
              >
                <Copy className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                Copy to… (Fast)
              </button>
              <button
                type="button"
                onClick={() => {
                  const target = actionEntry;
                  setActionEntry(null);
                  setConfirmDelete(target);
                }}
                className="flex w-full items-center gap-3 rounded-2xl bg-rose-50 px-4 py-2.5 text-sm font-semibold text-rose-600 transition hover:bg-rose-100 dark:bg-rose-500/15 dark:text-rose-400 dark:hover:bg-rose-500/25"
              >
                <Trash2 className="h-4 w-4" />
                Remove
              </button>
            </div>
          </div>
        </div>
      )}

      {/* MOVE / COPY REMOTE FOLDER PICKER MODAL */}
      {folderPicker && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/50 p-4 backdrop-blur-xs"
          onClick={(e) => e.target === e.currentTarget && !opBusy && setFolderPicker(null)}
        >
          <div className="w-full max-w-md rounded-3xl border border-slate-200 bg-white p-5 shadow-2xl dark:border-slate-700 dark:bg-slate-900">
            <div className="mb-3 flex items-center justify-between gap-2">
              <h3 className="text-base font-bold text-slate-900 dark:text-white">
                {folderPicker.mode === "move" ? "Move" : "Copy"} &ldquo;{folderPicker.item.name}&rdquo;
              </h3>
              <button
                type="button"
                disabled={opBusy}
                onClick={() => setFolderPicker(null)}
                className="rounded-full p-1.5 text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800"
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            <div className="mb-3 flex flex-wrap items-center gap-1 text-xs">
              <button
                type="button"
                onClick={() => navigateFolderPicker("")}
                className="rounded-full bg-slate-100 px-2.5 py-1 font-semibold text-slate-700 dark:bg-slate-800 dark:text-slate-200"
              >
                Root
              </button>
              {pickerCrumbs.map((c) => (
                <div key={c.path} className="inline-flex items-center gap-1">
                  <ChevronRight className="h-3.5 w-3.5 text-slate-400" />
                  <button
                    type="button"
                    onClick={() => navigateFolderPicker(c.path)}
                    className="rounded-full bg-slate-100 px-2.5 py-1 font-semibold text-slate-700 dark:bg-slate-800 dark:text-slate-200"
                  >
                    {c.name}
                  </button>
                </div>
              ))}
            </div>

            <div className="max-h-60 space-y-1.5 overflow-y-auto rounded-2xl border border-slate-200 bg-slate-50 p-2 dark:border-slate-700 dark:bg-slate-800/60">
              {folderPicker.loading ? (
                <div className="flex items-center justify-center py-8 text-xs text-slate-500">
                  <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                  Loading folders…
                </div>
              ) : folderPicker.folders.length === 0 ? (
                <p className="py-6 text-center text-xs text-slate-400">
                  No subfolders here.
                </p>
              ) : (
                folderPicker.folders.map((f) => (
                  <button
                    key={f.path}
                    type="button"
                    onClick={() => navigateFolderPicker(f.path)}
                    className="flex w-full items-center gap-2.5 rounded-xl px-3 py-2 text-left text-sm font-medium text-slate-800 transition hover:bg-white dark:text-slate-100 dark:hover:bg-slate-800"
                  >
                    <Folder className="h-4 w-4 shrink-0 text-amber-500" />
                    <span className="truncate">{f.name}</span>
                  </button>
                ))
              )}
            </div>

            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                disabled={opBusy}
                onClick={() => setFolderPicker(null)}
                className="rounded-full px-4 py-2 text-xs font-semibold text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={opBusy}
                onClick={confirmMoveOrCopy}
                className="inline-flex items-center gap-2 rounded-full bg-blue-600 px-5 py-2 text-xs font-bold text-white transition hover:bg-blue-700 disabled:opacity-60"
              >
                {opBusy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {folderPicker.mode === "move" ? "Move Here" : "Copy Here"}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* UPLOAD / STREAM-LOADING PROGRESS POP-UP WITH CIRCULAR SPINNER, SPEED, ETA & CANCEL (X) */}
      {activeTransfer && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/65 p-4 backdrop-blur-xs">
          <div className="w-full max-w-sm rounded-3xl border border-slate-200 bg-white p-6 text-center shadow-2xl dark:border-slate-700 dark:bg-slate-900">
            <div className="mb-3 flex items-center justify-between gap-2 text-left">
              <div className="min-w-0">
                <p className="text-sm font-bold text-slate-900 dark:text-white">
                  {activeTransfer.kind === "upload"
                    ? `Uploading${activeTransfer.total_files > 1 ? ` (${activeTransfer.file_index}/${activeTransfer.total_files})` : ""}…`
                    : "Loading media…"}
                </p>
                <p className="truncate text-xs text-slate-500 dark:text-slate-400">
                  {activeTransfer.file_name}
                </p>
              </div>
              <button
                type="button"
                onClick={handleCancelActiveTransfer}
                className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-rose-50 text-rose-600 transition hover:bg-rose-100 dark:bg-rose-500/15 dark:text-rose-400"
                aria-label="Cancel transfer"
                title="Cancel"
              >
                <X className="h-5 w-5" />
              </button>
            </div>

            <div className="my-4 flex justify-center">
              <CircularProgress percent={progressPct} />
            </div>

            <div className="h-2.5 w-full overflow-hidden rounded-full bg-slate-100 dark:bg-slate-800">
              <div
                className={`h-full rounded-full bg-gradient-to-r from-blue-600 to-sky-400 transition-all duration-150 ${
                  progressPct == null ? "w-1/3 animate-pulse" : ""
                }`}
                style={progressPct != null ? { width: `${progressPct}%` } : undefined}
              />
            </div>

            <div className="mt-3 flex flex-wrap items-center justify-between gap-2 font-mono text-xs text-slate-500 dark:text-slate-400">
              <span>
                {formatBytes(activeTransfer.bytes)}
                {activeTransfer.total_bytes > 0 ? ` / ${formatBytes(activeTransfer.total_bytes)}` : ""}
              </span>
              <span>
                {activeTransfer.speed_bps > 0 ? `${formatBytes(activeTransfer.speed_bps)}/s` : "Starting…"}
                {formatEtaSeconds(activeTransfer.eta_secs)
                  ? ` · ${formatEtaSeconds(activeTransfer.eta_secs)}`
                  : ""}
              </span>
            </div>

            <button
              type="button"
              onClick={handleCancelActiveTransfer}
              className="mt-5 inline-flex items-center gap-1.5 rounded-full border border-rose-200 bg-rose-50 px-5 py-2 text-xs font-bold text-rose-600 transition hover:bg-rose-100 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-400"
            >
              <X className="h-3.5 w-3.5" />
              Cancel
            </button>
          </div>
        </div>
      )}

      {/* DIRECT ZERO-COPY STREAMING PLAYER MODAL */}
      {streamPreview && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/80 p-3 backdrop-blur-sm sm:p-6"
          onClick={(e) => e.target === e.currentTarget && setStreamPreview(null)}
        >
          <div className="flex max-h-[92vh] w-full max-w-4xl flex-col overflow-hidden rounded-3xl border border-slate-700 bg-slate-900 text-white shadow-2xl">
            <div className="flex items-center justify-between gap-3 border-b border-slate-800 px-4 py-3">
              <div className="min-w-0">
                <p className="truncate text-sm font-bold">{streamPreview.entry.name}</p>
                <p className="text-[11px] text-emerald-400">
                  Direct live stream · No download or cache copy
                </p>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <button
                  type="button"
                  onClick={() => {
                    openStreamUrl(streamPreview.url, streamPreview.mime).catch((e) => {
                      setClientErr(e instanceof Error ? e.message : String(e));
                    });
                  }}
                  className="inline-flex items-center gap-1.5 rounded-full bg-violet-600 px-3 py-1.5 text-xs font-semibold text-white transition hover:bg-violet-500"
                >
                  <ExternalLink className="h-3.5 w-3.5" />
                  External Player
                </button>
                <button
                  type="button"
                  onClick={() => setStreamPreview(null)}
                  className="rounded-full p-1.5 text-slate-300 transition hover:bg-slate-800 hover:text-white"
                  aria-label="Close player"
                >
                  <X className="h-5 w-5" />
                </button>
              </div>
            </div>

            <div className="flex flex-1 items-center justify-center overflow-auto bg-black p-2 sm:p-4">
              {streamPreview.kind === "video" && !streamPreview.error && (
                <video
                  key={streamPreview.url}
                  src={streamPreview.url}
                  controls
                  autoPlay
                  playsInline
                  className="max-h-[72vh] w-full rounded-xl bg-black"
                  onError={() =>
                    setStreamPreview((prev) =>
                      prev
                        ? {
                            ...prev,
                            error:
                              "This video format cannot play inline. Use External Player above (streams directly without downloading).",
                          }
                        : null
                    )
                  }
                />
              )}
              {streamPreview.kind === "audio" && !streamPreview.error && (
                <div className="flex w-full max-w-md flex-col items-center gap-4 rounded-2xl bg-slate-900/90 p-6">
                  <div className="flex h-16 w-16 items-center justify-center rounded-2xl bg-pink-500/20 text-pink-400">
                    <FileAudio className="h-9 w-9" />
                  </div>
                  <p className="w-full truncate text-center text-sm font-semibold">
                    {streamPreview.entry.name}
                  </p>
                  <audio
                    key={streamPreview.url}
                    src={streamPreview.url}
                    controls
                    autoPlay
                    className="w-full"
                    onError={() =>
                      setStreamPreview((prev) =>
                        prev
                          ? {
                              ...prev,
                              error:
                                "This audio format cannot play inline. Use External Player above (streams directly without downloading).",
                            }
                          : null
                      )
                    }
                  />
                </div>
              )}
              {streamPreview.kind === "image" && !streamPreview.error && (
                <img
                  key={streamPreview.url}
                  src={streamPreview.url}
                  alt={streamPreview.entry.name}
                  className="max-h-[75vh] max-w-full rounded-xl object-contain"
                  onError={() =>
                    setStreamPreview((prev) =>
                      prev
                        ? {
                            ...prev,
                            error:
                              "Could not display image inline. Use External Player above to view directly.",
                          }
                        : null
                    )
                  }
                />
              )}
              {streamPreview.kind === "pdf" && !streamPreview.error && (
                <iframe
                  key={streamPreview.url}
                  src={streamPreview.url}
                  title={streamPreview.entry.name}
                  className="h-[74vh] w-full rounded-xl bg-white"
                />
              )}
              {streamPreview.error && (
                <div className="max-w-md space-y-4 rounded-2xl border border-slate-700 bg-slate-900 p-6 text-center">
                  <p className="text-sm text-slate-200">{streamPreview.error}</p>
                  <button
                    type="button"
                    onClick={() => {
                      openStreamUrl(streamPreview.url, streamPreview.mime).catch((e) => {
                        setClientErr(e instanceof Error ? e.message : String(e));
                      });
                    }}
                    className="inline-flex items-center gap-2 rounded-full bg-violet-600 px-5 py-2.5 text-sm font-bold text-white hover:bg-violet-500"
                  >
                    <ExternalLink className="h-4 w-4" />
                    Open in External Player
                  </button>
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
