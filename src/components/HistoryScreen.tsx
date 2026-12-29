import { useMemo, useState } from "react";
import {
  ArrowDownLeft,
  ArrowLeft,
  ArrowUpRight,
  CheckCircle2,
  Clock,
  Copy,
  Download,
  File as FileIcon,
  FolderInput,
  Play,
  Search,
  Trash2,
  Upload,
} from "lucide-react";
import { formatBytes, isAndroidRuntime } from "../api/beamshare";
import type { HistoryAction, SharedHistoryItem } from "../types";

type DirectionFilter = "all" | HistoryAction;

export function historyActionMeta(action: HistoryAction) {
  switch (action) {
    case "send":
      return {
        label: "Sent",
        preposition: "To",
        icon: ArrowUpRight,
        boxClass: "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400",
        badgeClass: "bg-blue-100 text-blue-700 dark:bg-blue-500/20 dark:text-blue-300",
      };
    case "receive":
      return {
        label: "Received",
        preposition: "From",
        icon: ArrowDownLeft,
        boxClass: "bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400",
        badgeClass: "bg-emerald-100 text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300",
      };
    case "stream":
      return {
        label: "Streamed",
        preposition: "From",
        icon: Play,
        boxClass: "bg-violet-50 text-violet-600 dark:bg-violet-500/15 dark:text-violet-400",
        badgeClass: "bg-violet-100 text-violet-700 dark:bg-violet-500/20 dark:text-violet-300",
      };
    case "download":
      return {
        label: "Downloaded",
        preposition: "From",
        icon: Download,
        boxClass: "bg-teal-50 text-teal-600 dark:bg-teal-500/15 dark:text-teal-400",
        badgeClass: "bg-teal-100 text-teal-700 dark:bg-teal-500/20 dark:text-teal-300",
      };
    case "upload":
      return {
        label: "Uploaded",
        preposition: "To",
        icon: Upload,
        boxClass: "bg-sky-50 text-sky-600 dark:bg-sky-500/15 dark:text-sky-400",
        badgeClass: "bg-sky-100 text-sky-700 dark:bg-sky-500/20 dark:text-sky-300",
      };
    case "move":
      return {
        label: "Moved",
        preposition: "On",
        icon: FolderInput,
        boxClass: "bg-amber-50 text-amber-600 dark:bg-amber-500/15 dark:text-amber-400",
        badgeClass: "bg-amber-100 text-amber-700 dark:bg-amber-500/20 dark:text-amber-300",
      };
    case "copy":
      return {
        label: "Copied",
        preposition: "On",
        icon: Copy,
        boxClass: "bg-indigo-50 text-indigo-600 dark:bg-indigo-500/15 dark:text-indigo-400",
        badgeClass: "bg-indigo-100 text-indigo-700 dark:bg-indigo-500/20 dark:text-indigo-300",
      };
  }
}

function formatDateTime(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "";
  try {
    return new Date(ms).toLocaleString(undefined, {
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "";
  }
}

export function HistoryScreen({
  items,
  onClear,
  onBack,
}: {
  items: SharedHistoryItem[];
  onClear: () => void;
  onBack: () => void;
}) {
  const [filter, setFilter] = useState<DirectionFilter>("all");
  const [query, setQuery] = useState("");
  const [confirmClear, setConfirmClear] = useState(false);

  const counts = useMemo(() => {
    const map: Record<DirectionFilter, number> = {
      all: items.length,
      send: 0,
      receive: 0,
      stream: 0,
      download: 0,
      upload: 0,
      move: 0,
      copy: 0,
    };
    for (const item of items) {
      map[item.direction] = (map[item.direction] || 0) + 1;
    }
    return map;
  }, [items]);

  const allTabs: { id: DirectionFilter; label: string; count: number }[] = [
    { id: "all", label: "All", count: counts.all },
    { id: "send", label: "Sent", count: counts.send },
    { id: "receive", label: "Received", count: counts.receive },
    { id: "stream", label: "Streamed", count: counts.stream },
    { id: "upload", label: "Uploaded", count: counts.upload },
    { id: "download", label: "Downloaded", count: counts.download },
    { id: "move", label: "Moved", count: counts.move },
    { id: "copy", label: "Copied", count: counts.copy },
  ];
  const filterTabs = allTabs.filter(
    (t) => t.id === "all" || t.id === "send" || t.id === "receive" || t.count > 0 || filter === t.id
  );

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return items.filter((item) => {
      if (filter !== "all" && item.direction !== filter) return false;
      if (!q) return true;
      return (
        item.file_name.toLowerCase().includes(q) ||
        item.peer_name.toLowerCase().includes(q) ||
        item.direction.toLowerCase().includes(q)
      );
    });
  }, [items, filter, query]);

  const totalBytes = useMemo(
    () => filtered.reduce((acc, item) => acc + item.size, 0),
    [filtered]
  );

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

        {items.length > 0 && !confirmClear && (
          <button
            type="button"
            onClick={() => setConfirmClear(true)}
            className="inline-flex items-center gap-1.5 rounded-full border border-slate-200 bg-white px-3.5 py-1.5 text-xs font-semibold text-slate-600 transition hover:border-rose-200 hover:bg-rose-50 hover:text-rose-600 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:border-rose-500/30 dark:hover:bg-rose-500/15 dark:hover:text-rose-400"
          >
            <Trash2 className="h-3.5 w-3.5" />
            Clear History
          </button>
        )}

        {confirmClear && (
          <div className="flex items-center gap-2">
            <span className="text-xs font-medium text-rose-600 dark:text-rose-400">
              Clear all?
            </span>
            <button
              type="button"
              onClick={() => {
                onClear();
                setConfirmClear(false);
              }}
              className="rounded-full bg-rose-600 px-3 py-1 text-xs font-semibold text-white transition hover:bg-rose-700"
            >
              Confirm
            </button>
            <button
              type="button"
              onClick={() => setConfirmClear(false)}
              className="rounded-full border border-slate-200 bg-white px-3 py-1 text-xs font-semibold text-slate-600 transition hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300"
            >
              Cancel
            </button>
          </div>
        )}
      </div>

      {/* Main Card */}
      <section className="rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div className="mb-5 flex flex-wrap items-start justify-between gap-3">
          <div>
            <h2 className="text-xl font-bold text-slate-900 dark:text-white">
              Activity History
            </h2>
            <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
              Completed sent, received, streamed, uploaded, downloaded, moved, and copied files.
            </p>
          </div>
          {items.length > 0 && (
            <div className="rounded-2xl bg-slate-100 px-3.5 py-2 text-right dark:bg-slate-800">
              <p className="text-xs font-semibold text-slate-900 dark:text-white">
                {filtered.length} item{filtered.length === 1 ? "" : "s"}
              </p>
              <p className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                {formatBytes(totalBytes)}
              </p>
            </div>
          )}
        </div>

        {items.length > 0 && (
          <div className="mb-4 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="flex flex-wrap gap-1 rounded-2xl bg-slate-100 p-1 dark:bg-slate-800">
              {filterTabs.map((tab) => {
                const active = filter === tab.id;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    onClick={() => setFilter(tab.id)}
                    className={`rounded-full px-3 py-1.5 text-xs font-semibold transition ${
                      active
                        ? "bg-white text-slate-900 shadow-xs dark:bg-slate-900 dark:text-white"
                        : "text-slate-600 hover:text-slate-900 dark:text-slate-400 dark:hover:text-white"
                    }`}
                  >
                    {tab.label}{" "}
                    <span className="ml-0.5 font-mono text-[11px] opacity-70">
                      {tab.count}
                    </span>
                  </button>
                );
              })}
            </div>

            <div className="relative sm:w-56">
              <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-slate-400" />
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Search file or device…"
                className="w-full rounded-full border border-slate-200 bg-slate-50 py-2 pl-9 pr-4 text-xs text-slate-900 outline-none transition focus:border-blue-500 focus:bg-white dark:border-slate-700 dark:bg-slate-800 dark:text-white"
              />
            </div>
          </div>
        )}

        {items.length === 0 ? (
          <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-slate-200 bg-slate-50/70 px-6 py-12 text-center dark:border-slate-700 dark:bg-slate-800/40">
            <div className="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl bg-slate-100 text-slate-500 dark:bg-slate-800 dark:text-slate-400">
              <Clock className="h-6 w-6" />
            </div>
            <p className="text-sm font-semibold text-slate-800 dark:text-slate-200">
              No file history yet
            </p>
            <p className="mt-1 max-w-xs text-xs text-slate-500 dark:text-slate-400">
              Completed transfers plus streamed, uploaded, downloaded, moved, and copied files appear here automatically.
            </p>
          </div>
        ) : filtered.length === 0 ? (
          <div className="rounded-2xl border border-dashed border-slate-200 bg-slate-50/70 px-4 py-10 text-center text-sm text-slate-500 dark:border-slate-700 dark:bg-slate-800/40 dark:text-slate-400">
            No history entries match your filter.
          </div>
        ) : (
          <div className={isAndroidRuntime() ? "space-y-2.5" : "grid gap-3 lg:grid-cols-2"}>
            {filtered.map((item) => {
              const meta = historyActionMeta(item.direction);
              const Icon = meta.icon;
              return (
                <div
                  key={item.id}
                  className="flex items-start gap-3 rounded-2xl border border-slate-200/80 bg-slate-50 p-3.5 dark:border-slate-800 dark:bg-slate-800/70"
                >
                  <div
                    className={`mt-0.5 flex h-10 w-10 shrink-0 items-center justify-center rounded-xl ${meta.boxClass}`}
                  >
                    <Icon className="h-5 w-5" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <p className="flex min-w-0 items-center gap-1.5 truncate text-sm font-semibold text-slate-900 dark:text-white">
                        <FileIcon className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                        <span className="truncate">{item.file_name}</span>
                      </p>
                      <span
                        className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-bold uppercase tracking-wide ${meta.badgeClass}`}
                      >
                        {meta.label}
                      </span>
                    </div>

                    <div className="mt-1 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-xs text-slate-500 dark:text-slate-400">
                      <span>
                        {meta.preposition}{" "}
                        <strong className="font-medium text-slate-700 dark:text-slate-200">
                          {item.peer_name}
                        </strong>
                      </span>
                      {item.size > 0 && (
                        <>
                          <span>·</span>
                          <span className="font-mono">{formatBytes(item.size)}</span>
                        </>
                      )}
                      {item.sha256_verified && (
                        <>
                          <span>·</span>
                          <span className="inline-flex items-center gap-1 font-medium text-emerald-600 dark:text-emerald-400">
                            <CheckCircle2 className="h-3 w-3" />
                            SHA-256
                          </span>
                        </>
                      )}
                      {item.completed_at_ms > 0 && (
                        <>
                          <span>·</span>
                          <span>{formatDateTime(item.completed_at_ms)}</span>
                        </>
                      )}
                    </div>

                    {item.direction !== "send" && item.saved_path && (
                      <p
                        className="mt-1 truncate font-mono text-[11px] text-slate-400 dark:text-slate-500"
                        title={item.saved_path}
                      >
                        {item.direction === "move" || item.direction === "copy"
                          ? `Dest: ${item.saved_path}`
                          : `Saved: ${item.saved_path}`}
                      </p>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>
    </div>
  );
}
