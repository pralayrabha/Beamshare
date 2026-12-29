import {
  ArrowLeft,
  ExternalLink,
  HardDrive,
  Lock,
  ShieldCheck,
  Smartphone,
  WifiOff,
} from "lucide-react";
import { openExternalUrl } from "../api/beamshare";

const GITHUB_REPO_URL = "https://github.com/pralayrabha/Beamshare";

export function PrivacyPolicyScreen({ onBack }: { onBack: () => void }) {
  return (
    <div className="space-y-5">
      <div className="flex items-center justify-between gap-2">
        <button
          type="button"
          onClick={onBack}
          className="inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-sm font-semibold text-slate-600 transition hover:bg-slate-200/70 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          <ArrowLeft className="h-4 w-4" />
          Back
        </button>
        <span className="text-xs font-semibold uppercase tracking-wider text-slate-400">
          Privacy &amp; Policy
        </span>
      </div>

      <section className="space-y-5 rounded-3xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900">
        <div className="flex items-start gap-3.5">
          <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-2xl bg-emerald-50 text-emerald-600 dark:bg-emerald-500/15 dark:text-emerald-400">
            <ShieldCheck className="h-6 w-6" />
          </div>
          <div>
            <h2 className="text-xl font-bold text-slate-900 dark:text-white">
              Privacy &amp; Policy
            </h2>
            <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
              Effective for Beamshare and PhoneStream (Windows, Linux, and Android).
            </p>
          </div>
        </div>

        <div className="rounded-2xl border border-emerald-200 bg-emerald-50/70 p-4 text-sm text-emerald-900 dark:border-emerald-500/30 dark:bg-emerald-500/10 dark:text-emerald-200">
          <strong>We do not collect any type of data.</strong> No personal information, files, file names, usage analytics, crash logs, advertising IDs, location history, or device telemetry are ever collected, uploaded, sold, or shared.
        </div>

        <div className="grid gap-4 md:grid-cols-2">
          <div className="rounded-2xl border border-slate-200 bg-slate-50 p-4 dark:border-slate-800 dark:bg-slate-800/60">
            <div className="mb-1.5 flex items-center gap-2 font-semibold text-slate-900 dark:text-white">
              <WifiOff className="h-4 w-4 text-blue-600 dark:text-blue-400" />
              100% Offline Local Transfers
            </div>
            <p className="text-xs leading-relaxed text-slate-600 dark:text-slate-300">
              All files travel strictly device-to-device over your local Wi-Fi network or mobile hotspot. There are no cloud servers, accounts, or third-party relays involved.
            </p>
          </div>

          <div className="rounded-2xl border border-slate-200 bg-slate-50 p-4 dark:border-slate-800 dark:bg-slate-800/60">
            <div className="mb-1.5 flex items-center gap-2 font-semibold text-slate-900 dark:text-white">
              <Lock className="h-4 w-4 text-blue-600 dark:text-blue-400" />
              Security &amp; Consent
            </div>
            <p className="text-xs leading-relaxed text-slate-600 dark:text-slate-300">
              Send/Receive transfers use direct TLS 1.3 encryption, SHA-256 integrity checks, and require explicit receiver approval before any file starts transferring. File Access/PhoneStream uses a random 6-digit PIN and stream token over local HTTP — use it only on trusted Wi-Fi or your personal hotspot. Connection details are hidden after devices connect.
            </p>
          </div>

          <div className="rounded-2xl border border-slate-200 bg-slate-50 p-4 dark:border-slate-800 dark:bg-slate-800/60">
            <div className="mb-1.5 flex items-center gap-2 font-semibold text-slate-900 dark:text-white">
              <Smartphone className="h-4 w-4 text-blue-600 dark:text-blue-400" />
              App Permissions Explained
            </div>
            <ul className="space-y-1 text-xs leading-relaxed text-slate-600 dark:text-slate-300">
              <li>
                <strong>Local Network / Wi-Fi Multicast:</strong> Discover nearby devices via mDNS / UDP broadcast.
              </li>
              <li>
                <strong>All Files Access (Android, optional):</strong> Used only when you choose to share your phone storage with your own computer or device.
              </li>
              <li>
                <strong>Notifications (optional):</strong> Alerts you about incoming requests and transfer progress.
              </li>
            </ul>
          </div>

          <div className="rounded-2xl border border-slate-200 bg-slate-50 p-4 dark:border-slate-800 dark:bg-slate-800/60">
            <div className="mb-1.5 flex items-center gap-2 font-semibold text-slate-900 dark:text-white">
              <HardDrive className="h-4 w-4 text-blue-600 dark:text-blue-400" />
              Local Storage &amp; User Control
            </div>
            <p className="text-xs leading-relaxed text-slate-600 dark:text-slate-300">
              Your device name, download folder, theme preference, TLS identity certificate, and completed transfer history are stored locally on your own device only. You can clear your transfer history or delete staged/cached streaming files anytime. Uninstalling the app removes all app data.
            </p>
          </div>
        </div>

        <div className="space-y-2 border-t border-slate-100 pt-4 text-xs leading-relaxed text-slate-500 dark:border-slate-800 dark:text-slate-400">
          <p>
            <strong>Third-Party Services &amp; External Links:</strong> The app does not embed third-party ads or trackers. Only when you explicitly tap <strong>Feedback</strong> or the repository link below will your browser open GitHub, which is governed by GitHub&apos;s own privacy policy.
          </p>
          <p>
            <strong>Children&apos;s Privacy:</strong> Because we collect no data from anyone, no information from children or adults is gathered or retained.
          </p>
          <p>
            <strong>Policy Updates &amp; Contact:</strong> As an open-source project, you can audit the complete source code, report bugs, or ask privacy questions directly on GitHub.
          </p>
        </div>

        <div className="flex justify-end pt-1">
          <button
            type="button"
            onClick={() => openExternalUrl(GITHUB_REPO_URL)}
            className="inline-flex items-center gap-2 rounded-full bg-slate-900 px-5 py-2.5 text-sm font-semibold text-white transition hover:bg-slate-800 dark:bg-white dark:text-slate-900 dark:hover:bg-slate-200"
          >
            <ExternalLink className="h-4 w-4" />
            View Source &amp; Contact on GitHub
          </button>
        </div>
      </section>
    </div>
  );
}
