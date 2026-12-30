import { useEffect, useId, useMemo } from "react";
import { AnimatePresence, motion, useMotionValue, useSpring, useTransform } from "framer-motion";
import { Laptop, Monitor, Radio, ShieldCheck, Smartphone } from "lucide-react";
import { Logo } from "./Logo";
import type { DiscoveredDevice } from "../types";

export function DeviceGlyph({
  platform,
  className = "h-6 w-6",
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

/**
 * Reusable ambient radar stage: central glowing Beamshare beacon,
 * three staggered expanding waves, and a rotating conic scan sweep.
 */
export function RadarField({
  tone = "blue",
  size = "lg",
  active = true,
  children,
}: {
  tone?: "blue" | "emerald";
  size?: "sm" | "md" | "lg";
  active?: boolean;
  children?: React.ReactNode;
}) {
  const dims =
    size === "sm"
      ? "h-28 w-28"
      : size === "md"
        ? "h-44 w-44"
        : "h-64 w-64 sm:h-72 sm:w-72";

  const ringBorder =
    tone === "emerald"
      ? "border-emerald-400/50 dark:border-emerald-400/35"
      : "border-cyan-400/50 dark:border-sky-400/35";

  const glowBg =
    tone === "emerald"
      ? "bg-[radial-gradient(circle,rgba(16,185,129,0.28)_0%,rgba(6,182,212,0.12)_48%,transparent_72%)]"
      : "bg-[radial-gradient(circle,rgba(37,99,235,0.28)_0%,rgba(6,182,212,0.14)_48%,transparent_72%)]";

  const sweepBg =
    tone === "emerald"
      ? "conic-gradient(from 0deg, transparent 0deg, rgba(16,185,129,0.24) 48deg, rgba(52,211,153,0.42) 60deg, transparent 62deg)"
      : "conic-gradient(from 0deg, transparent 0deg, rgba(6,182,212,0.22) 48deg, rgba(59,130,246,0.46) 60deg, transparent 62deg)";

  return (
    <div className={`relative flex items-center justify-center ${dims}`}>
      {/* Static concentric guide rings */}
      <div className="pointer-events-none absolute inset-[8%] rounded-full border border-slate-200/80 dark:border-slate-700/60" />
      <div className="pointer-events-none absolute inset-[26%] rounded-full border border-slate-200/80 dark:border-slate-700/60" />

      {/* Central ambient glow */}
      {active && (
        <div
          className={`beam-glow pointer-events-none absolute inset-[14%] rounded-full ${glowBg}`}
        />
      )}

      {/* Expanding radar waves */}
      {active && (
        <>
          <span
            className={`beam-wave pointer-events-none absolute inset-0 rounded-full border-2 ${ringBorder}`}
          />
          <span
            className={`beam-wave beam-wave-delay-1 pointer-events-none absolute inset-0 rounded-full border-2 ${ringBorder}`}
          />
          <span
            className={`beam-wave beam-wave-delay-2 pointer-events-none absolute inset-0 rounded-full border-2 ${ringBorder}`}
          />
        </>
      )}

      {/* Subtle rotating scanning light */}
      {active && (
        <div
          className="beam-scan pointer-events-none absolute inset-[4%] rounded-full"
          style={{ background: sweepBg }}
        />
      )}

      {/* Central glowing core */}
      <div className="relative z-10 flex items-center justify-center">
        {children ?? (
          <div
            className={`relative flex h-16 w-16 items-center justify-center rounded-full text-white shadow-xl ${
              tone === "emerald"
                ? "bg-gradient-to-br from-emerald-500 to-teal-500 shadow-emerald-500/35"
                : "bg-gradient-to-br from-blue-600 to-cyan-500 shadow-blue-600/35"
            }`}
          >
            <Radio className="h-7 w-7" />
          </div>
        )}
      </div>
    </div>
  );
}

const ORBIT_SLOTS = [
  { x: 0, y: -116 },
  { x: 112, y: -38 },
  { x: -112, y: -38 },
  { x: 90, y: 88 },
  { x: -90, y: 88 },
  { x: 0, y: 118 },
];

/**
 * Nearby device discovery stage with central glowing radar, expanding waves,
 * rotating scan beam, and floating device nodes that scale and glow when selected.
 */
export function RadarDiscoveryStage({
  devices,
  selectedDeviceId,
  onSelectDevice,
  compact = false,
}: {
  devices: DiscoveredDevice[];
  selectedDeviceId: string | null;
  onSelectDevice: (device: DiscoveredDevice) => void;
  compact?: boolean;
}) {
  const useOrbit = !compact && devices.length > 0 && devices.length <= 6;

  return (
    <div className="flex flex-col items-center">
      {/* Desktop orbit radar (<= 6 devices) */}
      <div className={`relative flex items-center justify-center ${useOrbit ? "my-4 h-[330px] w-full max-w-[440px]" : "my-4"}`}>
        <RadarField tone="blue" size={useOrbit ? "lg" : "md"} active>
          <div className="relative flex h-16 w-16 items-center justify-center rounded-full bg-white p-1.5 shadow-xl shadow-blue-600/25 ring-4 ring-blue-500/20 dark:bg-slate-900 dark:ring-sky-400/25">
            <Logo size={48} />
          </div>
        </RadarField>

        {useOrbit && (
          <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
            <AnimatePresence>
              {devices.map((dev, idx) => {
                const slot = ORBIT_SLOTS[idx % ORBIT_SLOTS.length];
                const selected = selectedDeviceId === dev.device_id;
                return (
                  <motion.div
                    key={dev.device_id}
                    initial={{ opacity: 0, scale: 0.4, x: 0, y: 0 }}
                    animate={{
                      opacity: 1,
                      scale: selected ? 1.14 : 1,
                      x: slot.x,
                      y: slot.y,
                    }}
                    exit={{ opacity: 0, scale: 0.4 }}
                    transition={{
                      type: "spring",
                      stiffness: 260,
                      damping: 22,
                      delay: idx * 0.06,
                    }}
                    className="pointer-events-auto absolute z-20"
                  >
                    <button
                      type="button"
                      onClick={() => onSelectDevice(dev)}
                      className="group flex flex-col items-center gap-1.5 focus:outline-none"
                    >
                      <div
                        className="beam-float relative flex h-14 w-14 items-center justify-center rounded-full transition-transform duration-200 group-hover:scale-110"
                        style={{ animationDelay: `${(idx * 0.45) % 2.5}s` }}
                      >
                        <span
                          className={`absolute -inset-1 rounded-full transition-opacity duration-300 ${
                            selected
                              ? "bg-gradient-to-tr from-blue-500 via-cyan-400 to-emerald-400 opacity-100 blur-[2px]"
                              : "bg-blue-400/25 opacity-0 group-hover:opacity-100"
                          }`}
                        />
                        <span
                          className={`relative flex h-14 w-14 items-center justify-center rounded-full border-2 bg-white text-blue-600 shadow-lg transition dark:bg-slate-900 dark:text-sky-400 ${
                            selected
                              ? "border-cyan-400 shadow-blue-500/40"
                              : "border-slate-200 shadow-slate-900/10 group-hover:border-blue-400 dark:border-slate-700"
                          }`}
                        >
                          <DeviceGlyph platform={dev.platform} className="h-6 w-6" />
                        </span>
                      </div>
                      <span
                        className={`max-w-[110px] truncate rounded-full px-2.5 py-0.5 text-[11px] font-bold shadow-xs backdrop-blur-sm ${
                          selected
                            ? "bg-blue-600 text-white"
                            : "bg-white/90 text-slate-800 ring-1 ring-slate-200/80 dark:bg-slate-900/90 dark:text-slate-100 dark:ring-slate-700"
                        }`}
                      >
                        {dev.device_name}
                      </span>
                    </button>
                  </motion.div>
                );
              })}
            </AnimatePresence>
          </div>
        )}
      </div>

      {/* Responsive card list for mobile/compact mode or > 6 devices (and secondary accessible details on desktop) */}
      {devices.length === 0 ? (
        <motion.p
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          className="max-w-md text-center text-sm text-slate-500 dark:text-slate-400"
        >
          Make sure the receiving device has Beamshare open with{" "}
          <strong className="text-slate-700 dark:text-slate-200">Visibility enabled</strong>{" "}
          on the same Wi-Fi or mobile hotspot.
        </motion.p>
      ) : (
        <div
          className={`mt-2 grid w-full gap-2.5 sm:grid-cols-2 ${
            compact ? "" : "lg:grid-cols-3"
          }`}
        >
          <AnimatePresence>
            {devices.map((dev, idx) => {
              const selected = selectedDeviceId === dev.device_id;
              return (
                <motion.button
                  key={dev.device_id}
                  layout
                  initial={{ opacity: 0, y: 12, scale: 0.94 }}
                  animate={{ opacity: 1, y: 0, scale: selected ? 1.03 : 1 }}
                  exit={{ opacity: 0, scale: 0.92 }}
                  whileHover={{ y: -2 }}
                  whileTap={{ scale: 0.97 }}
                  transition={{ type: "spring", stiffness: 320, damping: 24, delay: idx * 0.04 }}
                  type="button"
                  onClick={() => onSelectDevice(dev)}
                  className={`flex items-center gap-3 rounded-2xl border p-3.5 text-left transition ${
                    selected
                      ? "border-cyan-400 bg-blue-50/90 shadow-md shadow-blue-500/20 ring-2 ring-cyan-400/50 dark:border-sky-400 dark:bg-blue-500/15"
                      : "border-slate-200 bg-slate-50/90 hover:border-blue-400 hover:bg-blue-50/50 hover:shadow-md dark:border-slate-700 dark:bg-slate-800/75 dark:hover:border-sky-400"
                  }`}
                >
                  <motion.div
                    animate={{ scale: selected ? 1.12 : 1 }}
                    transition={{ type: "spring", stiffness: 340, damping: 20 }}
                    className={`relative flex h-11 w-11 shrink-0 items-center justify-center rounded-full bg-white text-blue-600 shadow-sm dark:bg-slate-900 dark:text-sky-400 ${
                      selected ? "ring-2 ring-cyan-400 shadow-blue-500/30" : ""
                    }`}
                  >
                    <DeviceGlyph platform={dev.platform} className="h-5 w-5" />
                  </motion.div>
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-bold text-slate-900 dark:text-white">
                      {dev.device_name}
                    </p>
                    <p className="truncate font-mono text-[11px] text-slate-500 dark:text-slate-400">
                      {dev.ip}:{dev.port} · {dev.discovered_via.toUpperCase()}
                    </p>
                  </div>
                </motion.button>
              );
            })}
          </AnimatePresence>
        </div>
      )}
    </div>
  );
}

/**
 * Animated connection wave connecting Sender → Receiver while establishing
 * the TLS link and waiting for receiver approval.
 */
export function ConnectionWaveStage({
  senderPlatform = "laptop",
  receiverName,
  receiverPlatform = "phone",
  phase,
}: {
  senderPlatform?: string;
  receiverName: string;
  receiverPlatform?: string;
  phase: "connecting" | "waiting_approval" | "connected";
}) {
  const gradId = useId();
  const isConnected = phase === "connected";
  const isWaiting = phase === "waiting_approval";

  const label = isConnected
    ? "Connected"
    : isWaiting
      ? "Waiting for Acceptance"
      : "Connecting";

  const badgeTone = isConnected
    ? "border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-500/30 dark:bg-emerald-500/15 dark:text-emerald-300"
    : isWaiting
      ? "border-cyan-200 bg-cyan-50 text-cyan-700 dark:border-cyan-500/30 dark:bg-cyan-500/15 dark:text-cyan-300"
      : "border-blue-200 bg-blue-50 text-blue-700 dark:border-blue-500/30 dark:bg-blue-500/15 dark:text-blue-300";

  return (
    <div className="flex flex-col items-center gap-5">
      <div className="flex w-full max-w-md items-center justify-between gap-2">
        {/* Sender node */}
        <motion.div
          initial={{ opacity: 0, x: -16 }}
          animate={{ opacity: 1, x: 0 }}
          className="flex flex-col items-center gap-2"
        >
          <div className="relative flex h-16 w-16 items-center justify-center rounded-full border-2 border-blue-200 bg-white text-blue-600 shadow-lg shadow-blue-500/15 dark:border-blue-500/30 dark:bg-slate-800 dark:text-sky-400">
            <DeviceGlyph platform={senderPlatform} className="h-7 w-7" />
          </div>
          <span className="text-xs font-semibold text-slate-500 dark:text-slate-400">
            This Device
          </span>
        </motion.div>

        {/* Animated wave bridge */}
        <div className="relative flex flex-1 items-center justify-center px-1">
          <svg
            viewBox="0 0 180 48"
            className="h-12 w-full overflow-visible"
            aria-hidden="true"
          >
            <defs>
              <linearGradient id={gradId} x1="0%" y1="0%" x2="100%" y2="0%">
                <stop offset="0%" stopColor="#2563eb" />
                <stop offset="50%" stopColor="#06b6d4" />
                <stop offset="100%" stopColor={isConnected ? "#10b981" : "#3b82f6"} />
              </linearGradient>
            </defs>
            {/* Base track wave */}
            <path
              d="M 4 24 Q 45 4 90 24 T 176 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="3"
              strokeLinecap="round"
              className="text-slate-200 dark:text-slate-700"
            />
            {/* Animated flowing wave */}
            <path
              d="M 4 24 Q 45 4 90 24 T 176 24"
              fill="none"
              stroke={`url(#${gradId})`}
              strokeWidth="4"
              strokeLinecap="round"
              strokeDasharray="10 8"
              className="beam-wave-flow"
            />
          </svg>
          <motion.div
            initial={{ scale: 0.9, opacity: 0.7 }}
            animate={{ scale: [0.95, 1.08, 0.95], opacity: [0.85, 1, 0.85] }}
            transition={{ duration: 1.8, repeat: Infinity, ease: "easeInOut" }}
            className="absolute flex h-8 w-8 items-center justify-center rounded-full bg-white text-blue-600 shadow-md ring-2 ring-cyan-400/40 dark:bg-slate-900 dark:text-cyan-400"
          >
            <ShieldCheck className="h-4 w-4" />
          </motion.div>
        </div>

        {/* Receiver node (scaled up with glowing circular border) */}
        <motion.div
          initial={{ opacity: 0, x: 16 }}
          animate={{ opacity: 1, x: 0 }}
          className="flex flex-col items-center gap-2"
        >
          <div className="relative flex h-20 w-20 items-center justify-center">
            <span
              className={`animate-pulse-ring absolute inset-0 rounded-full ${
                isConnected ? "bg-emerald-400/35" : "bg-cyan-400/35"
              }`}
            />
            <span
              className={`absolute -inset-1 rounded-full blur-[3px] ${
                isConnected
                  ? "bg-gradient-to-tr from-emerald-400 to-teal-300 opacity-80"
                  : "bg-gradient-to-tr from-blue-500 via-cyan-400 to-sky-400 opacity-80"
              }`}
            />
            <motion.div
              animate={{ scale: [1, 1.05, 1] }}
              transition={{ duration: 2.2, repeat: Infinity, ease: "easeInOut" }}
              className="relative flex h-18 w-18 items-center justify-center rounded-full border-2 border-white bg-white text-blue-600 shadow-xl dark:border-slate-900 dark:bg-slate-800 dark:text-sky-300"
            >
              <DeviceGlyph platform={receiverPlatform} className="h-8 w-8" />
            </motion.div>
          </div>
          <span className="max-w-[110px] truncate text-xs font-bold text-slate-900 dark:text-white">
            {receiverName}
          </span>
        </motion.div>
      </div>

      {/* Real connection state pill */}
      <motion.span
        key={phase}
        initial={{ opacity: 0, y: 6 }}
        animate={{ opacity: 1, y: 0 }}
        className={`inline-flex items-center gap-2 rounded-full border px-4 py-1.5 text-xs font-bold ${badgeTone}`}
      >
        <span
          className={`h-2 w-2 rounded-full ${
            isConnected
              ? "bg-emerald-500"
              : isWaiting
                ? "animate-pulse bg-cyan-500"
                : "animate-pulse bg-blue-500"
          }`}
        />
        {label}
      </motion.span>
    </div>
  );
}

const PARTICLE_COLORS = ["#2563eb", "#06b6d4", "#10b981", "#38bdf8", "#34d399", "#6366f1"];

/**
 * Large SVG circular progress ring around the receiver's device icon.
 * Progress glides smoothly via a Framer Motion spring without resetting
 * when new chunks or files arrive, then morphs into a glowing checkmark +
 * particle burst upon completion.
 */
export function TransferProgressRing({
  percent,
  platform = "phone",
  completed = false,
  tone = "blue",
}: {
  percent: number;
  platform?: string;
  completed?: boolean;
  tone?: "blue" | "emerald";
}) {
  const gradId = useId();
  const radius = 84;
  const strokeWidth = 10;
  const size = 200;
  const center = size / 2;
  const circumference = 2 * Math.PI * radius;

  const target = completed ? 100 : Math.max(0, Math.min(100, percent));
  const rawProgress = useMotionValue(target);
  const smoothProgress = useSpring(rawProgress, {
    stiffness: 95,
    damping: 22,
    mass: 0.7,
  });

  useEffect(() => {
    rawProgress.set(target);
  }, [target, rawProgress]);

  const strokeDashoffset = useTransform(
    smoothProgress,
    (v) => circumference * (1 - Math.max(0, Math.min(100, v)) / 100)
  );

  const particles = useMemo(
    () =>
      Array.from({ length: 12 }, (_, i) => {
        const angle = (i / 12) * Math.PI * 2;
        const dist = i % 2 === 0 ? 112 : 94;
        return {
          id: i,
          dx: Math.cos(angle) * dist,
          dy: Math.sin(angle) * dist,
          size: i % 3 === 0 ? 8 : 6,
          color: PARTICLE_COLORS[i % PARTICLE_COLORS.length],
        };
      }),
    []
  );

  return (
    <div className="relative flex h-[220px] w-[220px] items-center justify-center">
      {/* Ambient glow */}
      <motion.div
        animate={{
          opacity: completed ? [0.45, 0.85, 0.45] : [0.25, 0.48, 0.25],
          scale: completed ? [0.96, 1.08, 1] : [0.95, 1.02, 0.95],
        }}
        transition={{
          duration: completed ? 1.8 : 2.2,
          repeat: Infinity,
          ease: "easeInOut",
        }}
        className={`pointer-events-none absolute inset-4 rounded-full blur-2xl ${
          completed || tone === "emerald"
            ? "bg-emerald-400/35"
            : "bg-cyan-400/35"
        }`}
      />

      {/* Completion radial particle burst */}
      <AnimatePresence>
        {completed &&
          particles.map((pt) => (
            <motion.span
              key={pt.id}
              initial={{ x: 0, y: 0, opacity: 1, scale: 0.4 }}
              animate={{ x: pt.dx, y: pt.dy, opacity: 0, scale: 1.2 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.95, ease: [0.16, 1, 0.3, 1], delay: pt.id * 0.02 }}
              className="pointer-events-none absolute rounded-full"
              style={{
                width: pt.size,
                height: pt.size,
                backgroundColor: pt.color,
              }}
            />
          ))}
      </AnimatePresence>

      {/* Main SVG circular progress ring */}
      <svg
        width={size}
        height={size}
        viewBox={`0 0 ${size} ${size}`}
        className="relative z-10 -rotate-90"
        aria-hidden="true"
      >
        <defs>
          <linearGradient id={gradId} x1="0%" y1="0%" x2="100%" y2="100%">
            {completed ? (
              <>
                <stop offset="0%" stopColor="#10b981" />
                <stop offset="100%" stopColor="#34d399" />
              </>
            ) : tone === "emerald" ? (
              <>
                <stop offset="0%" stopColor="#10b981" />
                <stop offset="100%" stopColor="#06b6d4" />
              </>
            ) : (
              <>
                <stop offset="0%" stopColor="#2563eb" />
                <stop offset="55%" stopColor="#06b6d4" />
                <stop offset="100%" stopColor="#10b981" />
              </>
            )}
          </linearGradient>
        </defs>

        {/* Track */}
        <circle
          cx={center}
          cy={center}
          r={radius}
          fill="none"
          stroke="currentColor"
          strokeWidth={strokeWidth}
          className="text-slate-200/80 dark:text-slate-800"
        />

        {/* Animated progress arc */}
        <motion.circle
          cx={center}
          cy={center}
          r={radius}
          fill="none"
          stroke={`url(#${gradId})`}
          strokeWidth={strokeWidth}
          strokeLinecap="round"
          strokeDasharray={circumference}
          style={{ strokeDashoffset }}
        />
      </svg>

      {/* Center icon transforming into success checkmark */}
      <div className="absolute z-20 flex flex-col items-center justify-center">
        <AnimatePresence mode="wait">
          {completed ? (
            <motion.div
              key="done"
              initial={{ scale: 0.5, opacity: 0 }}
              animate={{ scale: 1, opacity: 1 }}
              transition={{ type: "spring", stiffness: 280, damping: 18 }}
              className="flex h-24 w-24 items-center justify-center rounded-full bg-gradient-to-br from-emerald-500 to-teal-400 text-white shadow-xl shadow-emerald-500/40"
            >
              <svg viewBox="0 0 48 48" className="h-12 w-12" fill="none">
                <motion.path
                  d="M12 25 L21 34 L37 15"
                  stroke="white"
                  strokeWidth="5"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  initial={{ pathLength: 0 }}
                  animate={{ pathLength: 1 }}
                  transition={{ duration: 0.45, delay: 0.1, ease: "easeOut" }}
                />
              </svg>
            </motion.div>
          ) : (
            <motion.div
              key="active"
              initial={{ scale: 0.85, opacity: 0 }}
              animate={{ scale: 1, opacity: 1 }}
              exit={{ scale: 0.7, opacity: 0 }}
              className="flex flex-col items-center gap-1.5"
            >
              <div
                className={`flex h-16 w-16 items-center justify-center rounded-full bg-white shadow-lg ring-4 dark:bg-slate-900 ${
                  tone === "emerald"
                    ? "text-emerald-600 ring-emerald-500/20 dark:text-emerald-400"
                    : "text-blue-600 ring-cyan-400/20 dark:text-sky-400"
                }`}
              >
                <DeviceGlyph platform={platform} className="h-8 w-8" />
              </div>
              <span className="font-mono text-2xl font-extrabold tracking-tight text-slate-900 dark:text-white">
                {Math.round(target)}%
              </span>
            </motion.div>
          )}
        </AnimatePresence>
      </div>
    </div>
  );
}
