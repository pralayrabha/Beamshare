import { CheckCircle2, AlertCircle, Info, X } from "lucide-react";

export interface ToastItem {
  id: number;
  title: string;
  body?: string;
  level: "success" | "error" | "warning" | "info";
}

export function ToastStack({
  items,
  onDismiss,
}: {
  items: ToastItem[];
  onDismiss: (id: number) => void;
}) {
  if (items.length === 0) return null;
  return (
    <div className="fixed bottom-5 right-5 z-50 flex max-w-sm flex-col gap-2.5">
      {items.map((t) => {
        const icon =
          t.level === "success" ? (
            <CheckCircle2 className="h-5 w-5 shrink-0 text-emerald-500" />
          ) : t.level === "error" ? (
            <AlertCircle className="h-5 w-5 shrink-0 text-rose-500" />
          ) : t.level === "warning" ? (
            <AlertCircle className="h-5 w-5 shrink-0 text-amber-500" />
          ) : (
            <Info className="h-5 w-5 shrink-0 text-blue-500" />
          );
        return (
          <div
            key={t.id}
            role="status"
            className="flex items-start gap-3 rounded-2xl border border-slate-200 bg-white/95 p-3.5 shadow-xl backdrop-blur dark:border-slate-700 dark:bg-slate-800/95"
          >
            {icon}
            <div className="min-w-0 flex-1">
              <p className="text-sm font-semibold text-slate-900 dark:text-white">{t.title}</p>
              {t.body && (
                <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">{t.body}</p>
              )}
            </div>
            <button
              type="button"
              onClick={() => onDismiss(t.id)}
              className="rounded-lg p-1 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-slate-700 dark:hover:text-slate-200"
              aria-label="Dismiss notification"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        );
      })}
    </div>
  );
}
