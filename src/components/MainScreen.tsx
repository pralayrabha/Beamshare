import { motion } from "framer-motion";
import {
  ArrowDownLeft,
  ArrowUpRight,
  ChevronRight,
  Clock,
  EyeOff,
  Laptop,
  Monitor,
  Radio,
  Smartphone,
} from "lucide-react";
import { formatBytes, isAndroidRuntime } from "../api/beamshare";
import { historyActionMeta } from "./HistoryScreen";
import { RadarField } from "./BeamAnimations";
import type { DiscoveredDevice, EngineStatus, SharedHistoryItem } from "../types";

function DeviceIcon({
  platform,
  className = "h-5 w-5",
}: {
  platform: string;
  className?: string;
}) {
  const p = platform.toLowerCase();
  if (p.includes("android") || p.includes("ios") || p.includes("phone")) {
    return <Smartphone className={className} />;
  }
  if (p.includes("windows") || p.includes("linux") || p.includes("mac")) {
    return <Laptop className={className} />;
  }
  return <Monitor className={className} />;
}

export function MainScreen({
  status,
  devices,
  pendingCount,
  recentHistory,
  onOpenSend,
  onOpenReceive,
  onOpenHistory,
  onToggleVisibility,
}: {
  status: EngineStatus;
  devices: DiscoveredDevice[];
  pendingCount: number;
  recentHistory: SharedHistoryItem[];
  onOpenSend: () => void;
  onOpenReceive: () => void;
  onOpenHistory: () => void;
  onToggleVisibility: () => void;
}) {
  const isDesktop = !isAndroidRuntime();

  return (
    <div className={isDesktop ? "grid gap-5 lg:grid-cols-12 lg:items-start" : "space-y-6"}>
      <div className={isDesktop ? "space-y-5 lg:col-span-7" : "space-y-6"}>
        {/* Primary Beamshare Send & Receive Action Cards */}
        <div className="grid gap-4 sm:grid-cols-2">
          <motion.button
            whileHover={{ y: -3 }}
            whileTap={{ scale: 0.98 }}
            transition={{ type: "spring", stiffness: 320, damping: 24 }}
            type="button"
            onClick={onOpenSend}
            className="group relative flex flex-col justify-between overflow-hidden rounded-3xl bg-gradient-to-br from-blue-600 via-blue-600 to-cyan-500 p-6 text-left text-white shadow-lg shadow-blue-600/20"
          >
            <div className="pointer-events-none absolute -right-10 -top-10 h-32 w-32 rounded-full bg-white/10 blur-xl" />
            <div className="relative flex h-12 w-12 items-center justify-center rounded-2xl bg-white/20 backdrop-blur-sm">
              <ArrowUpRight className="h-6 w-6" />
            </div>
            <div className="relative mt-8 flex items-end justify-between">
              <div>
                <h2 className="text-xl font-bold tracking-tight">Send Files</h2>
                <p className="mt-1 text-sm text-blue-50/90">
                  Select files, discover a receiver, and transfer securely
                </p>
              </div>
              <ChevronRight className="h-5 w-5 opacity-80 transition group-hover:translate-x-1" />
            </div>
          </motion.button>

          <motion.button
            whileHover={{ y: -3 }}
            whileTap={{ scale: 0.98 }}
            transition={{ type: "spring", stiffness: 320, damping: 24 }}
            type="button"
            onClick={onOpenReceive}
            className="group relative flex flex-col justify-between overflow-hidden rounded-3xl border border-slate-200 bg-white p-6 text-left text-slate-900 shadow-sm transition-colors hover:border-cyan-400 hover:shadow-lg dark:border-slate-800 dark:bg-slate-900 dark:text-white dark:hover:border-sky-400/60"
          >
            <div className="flex w-full items-start justify-between">
              <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400">
                <ArrowDownLeft className="h-6 w-6" />
              </div>
              {pendingCount > 0 && (
                <motion.span
                  initial={{ scale: 0.7 }}
                  animate={{ scale: 1 }}
                  className="rounded-full bg-blue-600 px-2.5 py-1 text-xs font-bold text-white shadow-sm"
                >
                  {pendingCount} incoming
                </motion.span>
              )}
            </div>
            <div className="mt-8 flex items-end justify-between">
              <div>
                <h2 className="text-xl font-bold tracking-tight">Receive Files</h2>
                <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                  Become visible and approve incoming transfer requests
                </p>
              </div>
              <ChevronRight className="h-5 w-5 text-slate-400 transition group-hover:translate-x-1" />
            </div>
          </motion.button>
        </div>

        {/* Device Visibility Status Row */}
        <div className="flex items-center justify-between gap-4 rounded-3xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="flex items-center gap-3.5">
            <div className="relative flex h-11 w-11 shrink-0 items-center justify-center">
              {status.visibility_enabled && (
                <span className="animate-pulse-ring absolute inset-0 rounded-2xl bg-emerald-500/25" />
              )}
              <div
                className={`relative flex h-11 w-11 items-center justify-center rounded-2xl transition-colors ${
                  status.visibility_enabled
                    ? "bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400"
                    : "bg-slate-100 text-slate-500 dark:bg-slate-800 dark:text-slate-400"
                }`}
              >
                {status.visibility_enabled ? (
                  <Radio className="h-5 w-5" />
                ) : (
                  <EyeOff className="h-5 w-5" />
                )}
              </div>
            </div>
            <div>
              <p className="text-sm font-semibold text-slate-900 dark:text-white">
                {status.visibility_enabled
                  ? "Visible to nearby devices"
                  : "Hidden from nearby devices"}
              </p>
              <p className="text-xs text-slate-500 dark:text-slate-400">
                {status.device_name} ·{" "}
                {status.local_ips[0]
                  ? `${status.local_ips[0]}:${status.transfer_port}`
                  : "Waiting for Wi-Fi / Hotspot"}
              </p>
            </div>
          </div>

          <button
            type="button"
            role="switch"
            aria-checked={status.visibility_enabled}
            onClick={onToggleVisibility}
            className={`relative inline-flex h-7 w-12 shrink-0 cursor-pointer items-center rounded-full transition ${
              status.visibility_enabled ? "bg-emerald-500" : "bg-slate-300 dark:bg-slate-700"
            }`}
          >
            <span
              className={`inline-block h-5 w-5 transform rounded-full bg-white shadow transition ${
                status.visibility_enabled ? "translate-x-6" : "translate-x-1"
              }`}
            />
          </button>
        </div>

        {/* Nearby Devices Section with ambient radar */}
        <section className="rounded-3xl border border-slate-200 bg-white p-5 shadow-sm dark:border-slate-800 dark:bg-slate-900">
          <div className="mb-4 flex items-center justify-between">
            <div>
              <h3 className="text-base font-bold text-slate-900 dark:text-white">
                Nearby Devices
              </h3>
              <p className="text-xs text-slate-500 dark:text-slate-400">
                Discovered automatically via mDNS / DNS-SD &amp; local Wi-Fi
              </p>
            </div>
            <span className="rounded-full bg-slate-100 px-2.5 py-1 text-xs font-semibold text-slate-600 dark:bg-slate-800 dark:text-slate-300">
              {devices.length} online
            </span>
          </div>

          {devices.length === 0 ? (
            <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-slate-200 bg-slate-50/70 px-4 py-7 text-center dark:border-slate-700 dark:bg-slate-800/40">
              <RadarField tone="blue" size="sm" active />
              <p className="mt-2 text-sm font-medium text-slate-700 dark:text-slate-300">
                Scanning for visible receivers nearby…
              </p>
              <p className="mt-1 max-w-xs text-xs text-slate-500 dark:text-slate-400">
                Open Beamshare on the other device on the same Wi-Fi or mobile hotspot and turn on{" "}
                <strong>Receive Files</strong> visibility.
              </p>
            </div>
          ) : (
            <div className="grid gap-2.5 sm:grid-cols-2">
              {devices.map((dev, idx) => (
                <motion.div
                  key={dev.device_id}
                  initial={{ opacity: 0, y: 10, scale: 0.96 }}
                  animate={{ opacity: 1, y: 0, scale: 1 }}
                  whileHover={{ y: -2 }}
                  transition={{ type: "spring", stiffness: 280, damping: 24, delay: idx * 0.04 }}
                  onClick={onOpenSend}
                  className="flex cursor-pointer items-center gap-3 rounded-2xl border border-slate-200 bg-slate-50 p-3.5 transition hover:border-cyan-400 hover:bg-blue-50/50 hover:shadow-md dark:border-slate-700 dark:bg-slate-800/70 dark:hover:border-sky-400/60"
                >
                  <div className="beam-float flex h-10 w-10 shrink-0 items-center justify-center rounded-full bg-white text-blue-600 shadow-sm ring-2 ring-cyan-400/20 dark:bg-slate-900 dark:text-sky-400">
                    <DeviceIcon platform={dev.platform} />
                  </div>
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-semibold text-slate-900 dark:text-white">
                      {dev.device_name}
                    </p>
                    <p className="truncate font-mono text-[11px] text-slate-500 dark:text-slate-400">
                      {dev.ip} · {dev.discovered_via.toUpperCase()}
                    </p>
                  </div>
                </motion.div>
              ))}
            </div>
          )}
        </section>
      </div>

      {/* Recent Shared History Preview */}
      <section
        className={`rounded-3xl border border-slate-200 bg-white p-5 shadow-sm dark:border-slate-800 dark:bg-slate-900 ${
          isDesktop ? "flex max-h-[calc(100vh-140px)] flex-col overflow-hidden lg:col-span-5" : ""
        }`}
      >
        <div className="flex shrink-0 items-center justify-between gap-2">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-300">
              <Clock className="h-4 w-4" />
            </div>
            <div>
              <h3 className="text-base font-bold text-slate-900 dark:text-white">
                Recent History
              </h3>
              <p className="text-xs text-slate-500 dark:text-slate-400">
                Completed shares &amp; file actions
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onOpenHistory}
            className="inline-flex shrink-0 items-center gap-1 rounded-full bg-slate-100 px-3 py-1.5 text-xs font-semibold text-slate-700 transition hover:bg-slate-200 dark:bg-slate-800 dark:text-slate-200 dark:hover:bg-slate-700"
          >
            View all
            <ChevronRight className="h-3.5 w-3.5" />
          </button>
        </div>

        {recentHistory.length === 0 ? (
          <p className="mt-4 rounded-2xl border border-dashed border-slate-200 bg-slate-50/70 px-4 py-4 text-center text-xs text-slate-500 dark:border-slate-700 dark:bg-slate-800/40 dark:text-slate-400">
            No completed transfers yet. Finished files and actions will show up here.
          </p>
        ) : (
          <div
            className={`mt-4 space-y-2 ${
              isDesktop ? "min-h-0 flex-1 overflow-x-hidden overflow-y-auto pr-1" : ""
            }`}
          >
            {recentHistory.map((item) => {
              const meta = historyActionMeta(item.direction);
              const Icon = meta.icon;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={onOpenHistory}
                  className="flex w-full min-w-0 items-center gap-3 rounded-2xl border border-slate-200/80 bg-slate-50 p-3 text-left transition hover:border-blue-300 dark:border-slate-800 dark:bg-slate-800/60 dark:hover:border-blue-500/40"
                >
                  <div
                    className={`flex h-9 w-9 shrink-0 items-center justify-center rounded-xl ${meta.boxClass}`}
                  >
                    <Icon className="h-4 w-4" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-semibold text-slate-900 dark:text-white">
                      {item.file_name}
                    </p>
                    <p className="truncate text-xs text-slate-500 dark:text-slate-400">
                      {meta.label} {meta.preposition.toLowerCase()} {item.peer_name}
                      {item.size > 0 ? ` · ${formatBytes(item.size)}` : ""}
                    </p>
                  </div>
                </button>
              );
            })}
          </div>
        )}
      </section>
    </div>
  );
}
