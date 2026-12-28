import { useMemo, useState } from "react";
import {
  ArrowDownLeft,
  ArrowLeft,
  ArrowUpRight,
  CheckCircle2,
  Clock,
  File as FileIcon,
  Search,
  Trash2,
} from "lucide-react";
import { formatBytes, isAndroidRuntime } from "../api/beamshare";
import type { SharedHistoryItem } from "../types";

type DirectionFilter = "all" | "send" | "receive";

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

  const sentCount = useMemo(() => items.filter((i) => i.direction === "send").length, [items]);
  const receivedCount = useMemo(
    () => items.filter((i) => i.direction === "receive").length,
    [items]
  );

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return items.filter((item) => {
      if (filter !== "all" && item.direction !== filter) return false;
      if (!q) return true;
      return (
        item.file_name.toLowerCase().includes(q) ||
        item.peer_name.toLowerCase().includes(q)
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
              Shared History
            </h2>
            <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
              Only completed files you shared or received are recorded here.
            </p>
          </div>
          {items.length > 0 && (
            <div className="rounded-2xl bg-slate-100 px-3.5 py-2 text-right dark:bg-slate-800">
              <p className="text-xs font-semibold text-slate-900 dark:text-white">
                {filtered.length} file{filtered.length === 1 ? "" : "s"}
              </p>
              <p className="font-mono text-[11px] text-slate-500 dark:text-slate-400">
                {formatBytes(totalBytes)}
              </p>
            </div>
          )}
        </div>

        {items.length > 0 && (
          <div className="mb-4 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="inline-flex rounded-full bg-slate-100 p-1 dark:bg-slate-800">
              {(
                [
                  { id: "all", label: "All", count: items.length },
                  { id: "send", label: "Sent", count: sentCount },
                  { id: "receive", label: "Received", count: receivedCount },
                ] as const
              ).map((tab) => {
                const active = filter === tab.id;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    onClick={() => setFilter(tab.id)}
                    className={`rounded-full px-3.5 py-1.5 text-xs font-semibold transition ${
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
              No shared files yet
            </p>
            <p className="mt-1 max-w-xs text-xs text-slate-500 dark:text-slate-400">
              Files appear here once a transfer finishes successfully. Cancelled, rejected, and failed transfers are never shown.
            </p>
          </div>
        ) : filtered.length === 0 ? (
          <div className="rounded-2xl border border-dashed border-slate-200 bg-slate-50/70 px-4 py-10 text-center text-sm text-slate-500 dark:border-slate-700 dark:bg-slate-800/40 dark:text-slate-400">
            No completed files match your filter.
          </div>
        ) : (
          <div className="max-h-[65vh] space-y-2.5 overflow-y-auto pr-1">
            {filtered.map((item) => {
              const isSent = item.direction === "send";
              const isDesktop = !isAndroidRuntime();
              return (
                <div
                  key={item.id}
                  className={`flex gap-3 rounded-2xl border border-slate-200/80 bg-slate-50 p-3.5 dark:border-slate-800 dark:bg-slate-800/70 ${
                    isDesktop ? "flex-col items-start" : "items-start"
                  }`}
                >
                  <div className="flex w-full items-center gap-3">
                    <div
                      className={`flex h-10 w-10 shrink-0 items-center justify-center rounded-xl ${
                        isSent
                          ? "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
                          : "bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400"
                      }`}
                    >
                      {isSent ? (
                        <ArrowUpRight className="h-5 w-5" />
                      ) : (
                        <ArrowDownLeft className="h-5 w-5" />
                      )}
                    </div>
                    {isDesktop ? (
                      <div className="min-w-0 flex-1 space-y-1">
                        <span
                          className={`inline-block rounded-full px-2 py-0.5 text-[10px] font-bold uppercase tracking-wide ${
                            isSent
                              ? "bg-blue-100 text-blue-700 dark:bg-blue-500/20 dark:text-blue-300"
                              : "bg-emerald-100 text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300"
                          }`}
                        >
                          {isSent ? "Sent" : "Received"}
                        </span>
                        <p className="flex min-w-0 items-center gap-1.5 break-all text-sm font-semibold text-slate-900 dark:text-white">
                          <FileIcon className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                          <span>{item.file_name}</span>
                        </p>
                      </div>
                    ) : (
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <p className="flex min-w-0 items-center gap-1.5 truncate text-sm font-semibold text-slate-900 dark:text-white">
                            <FileIcon className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                            <span className="truncate">{item.file_name}</span>
                          </p>
                          <span
                            className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-bold uppercase tracking-wide ${
                              isSent
                                ? "bg-blue-100 text-blue-700 dark:bg-blue-500/20 dark:text-blue-300"
                                : "bg-emerald-100 text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300"
                            }`}
                          >
                            {isSent ? "Sent" : "Received"}
                          </span>
                        </div>

                        <div className="mt-1 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-xs text-slate-500 dark:text-slate-400">
                          <span>
                            {isSent ? "To" : "From"}{" "}
                            <strong className="font-medium text-slate-700 dark:text-slate-200">
                              {item.peer_name}
                            </strong>
                          </span>
                          <span>·</span>
                          <span className="font-mono">{formatBytes(item.size)}</span>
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

                        {!isSent && item.saved_path && (
                          <p
                            className="mt-1 truncate font-mono text-[11px] text-slate-400 dark:text-slate-500"
                            title={item.saved_path}
                          >
                            Saved: {item.saved_path}
                          </p>
                        )}
                      </div>
                    )}
                  </div>

                  {isDesktop && (
                    <div className="w-full space-y-1 pl-13 text-xs text-slate-500 dark:text-slate-400">
                      <p>
                        {isSent ? "To: " : "From: "}
                        <strong className="font-medium text-slate-700 dark:text-slate-200">
                          {item.peer_name}
                        </strong>
                      </p>
                      <p className="font-mono text-slate-700 dark:text-slate-200">
                        {formatBytes(item.size)}
                      </p>
                      {item.sha256_verified && (
                        <p className="inline-flex items-center gap-1 font-medium text-emerald-600 dark:text-emerald-400">
                          <CheckCircle2 className="h-3 w-3" />
                          SHA-256 verified
                        </p>
                      )}
                      {item.completed_at_ms > 0 && <p>{formatDateTime(item.completed_at_ms)}</p>}
                      {!isSent && item.saved_path && (
                        <p
                          className="break-all font-mono text-[11px] text-slate-400 dark:text-slate-500"
                          title={item.saved_path}
                        >
                          Saved: {item.saved_path}
                        </p>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </section>
    </div>
  );
}
