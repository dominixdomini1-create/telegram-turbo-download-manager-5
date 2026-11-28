import React, { useMemo, useState } from "react";
import { Check, CheckCircle2, Copy, FolderOpen, History, Search, Trash2 } from "lucide-react";
import { useApp } from "../app/ctx";
import { fmtBytes, fmtDate, fmtSpeed } from "../app/format";
import { tauriApi } from "../app/tauriBridge";
import { ActionButton } from "./ActionButton";
import { ConfirmDialog } from "./ConfirmDialog";

export function HistoryView() {
  const { snap, t, lang, isTauri, refreshSnapshot, notify } = useApp();
  const [query, setQuery] = useState("");
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const history = snap?.history ?? [];

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return history;
    return history.filter(
      (h) =>
        h.filename.toLowerCase().includes(q) ||
        h.dest_path.toLowerCase().includes(q)
    );
  }, [history, query]);

  const totalBytes = useMemo(
    () => history.reduce((acc, h) => acc + h.size_bytes, 0),
    [history]
  );

  const handleCopy = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      notify("success", t.bytesCopied);
      window.setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1800);
    } catch {
      notify("error", "Clipboard unavailable");
    }
  };

  const handleOpenFolder = async (path: string) => {
    if (!isTauri) {
      notify("info", t.runtimeDisconnectedBanner);
      return;
    }
    try {
      await tauriApi.openFolder(path);
    } catch (e) {
      notify("error", String(e));
    }
  };

  const handleClear = async () => {
    if (!isTauri) {
      notify("info", t.runtimeDisconnectedBanner);
      setConfirmClear(false);
      return;
    }
    setClearing(true);
    try {
      await tauriApi.clearHistory();
      await refreshSnapshot();
    } catch (e) {
      notify("error", String(e));
    } finally {
      setClearing(false);
      setConfirmClear(false);
    }
  };

  return (
    <div className="space-y-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold tracking-tight text-slate-900 dark:text-slate-50">
            {t.histTitle}
          </h1>
          <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
            {t.histSubtitle}
          </p>
        </div>
        <div className="flex items-center gap-3">
          <span className="text-xs text-slate-500 dark:text-slate-400 tabular-nums">
            {history.length} {t.filesUnit} · {fmtBytes(totalBytes)}
          </span>
          <ActionButton
            variant="danger"
            size="sm"
            disabled={history.length === 0}
            icon={<Trash2 className="w-3.5 h-3.5" />}
            onClick={() => setConfirmClear(true)}
          >
            {t.btnClearHistory}
          </ActionButton>
        </div>
      </div>

      {/* Search */}
      <div className="relative max-w-md">
        <Search className="w-3.5 h-3.5 text-slate-400 absolute top-1/2 -translate-y-1/2 start-3 pointer-events-none" />
        <input
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t.histSearchPlaceholder}
          className="w-full h-9 ps-9 pe-3 rounded-lg text-xs bg-white dark:bg-[#131924] border border-slate-200 dark:border-slate-800 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
        />
      </div>

      {filtered.length === 0 ? (
        <div className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] px-6 py-14 text-center">
          <History className="w-9 h-9 mx-auto text-slate-300 dark:text-slate-700" />
          <p className="mt-3 text-sm font-medium text-slate-700 dark:text-slate-300">
            {t.histEmptyTitle}
          </p>
          <p className="mt-1 text-xs text-slate-500 dark:text-slate-400 max-w-md mx-auto">
            {t.histEmptyDesc}
          </p>
        </div>
      ) : (
        <div className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] divide-y divide-slate-200/70 dark:divide-slate-800/70 overflow-hidden">
          {filtered.map((item) => (
            <div
              key={item.id}
              className="px-5 py-3.5 flex flex-wrap items-center justify-between gap-3 hover:bg-slate-50/70 dark:hover:bg-slate-800/30 transition-colors"
            >
              <div className="min-w-0 flex-1 space-y-1">
                <div className="flex items-center gap-2 min-w-0">
                  <CheckCircle2 className="w-4 h-4 text-emerald-500 shrink-0" />
                  <span
                    dir="auto"
                    className="text-sm font-medium text-slate-900 dark:text-slate-100 truncate"
                  >
                    {item.filename}
                  </span>
                </div>
                <div className="text-xs text-slate-500 dark:text-slate-400 tabular-nums flex flex-wrap items-center gap-x-2 gap-y-0.5">
                  <span>{fmtBytes(item.size_bytes)}</span>
                  <span>·</span>
                  <span>
                    {t.labelAvgSpeed}: {fmtSpeed(item.avg_speed_bps)}
                  </span>
                  <span>·</span>
                  <span>{fmtDate(item.completed_at, lang)}</span>
                  <span>·</span>
                  <span className={item.sha256 ? "text-emerald-600 dark:text-emerald-400" : ""}>
                    {item.sha256 ? t.histVerified : t.histUnverified}
                  </span>
                </div>
                <div
                  dir="ltr"
                  className="text-[11px] font-mono text-slate-400 dark:text-slate-500 truncate"
                >
                  {item.dest_path}
                </div>
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                <ActionButton
                  variant="secondary"
                  size="xs"
                  icon={<FolderOpen className="w-3.5 h-3.5" />}
                  onClick={() => handleOpenFolder(item.dest_path)}
                >
                  {t.btnOpenFolder}
                </ActionButton>
                <ActionButton
                  variant="ghost"
                  size="xs"
                  visualState={copiedKey === `path:${item.id}` ? "success" : "idle"}
                  icon={
                    copiedKey === `path:${item.id}` ? (
                      <Check className="w-3.5 h-3.5" />
                    ) : (
                      <Copy className="w-3.5 h-3.5" />
                    )
                  }
                  onClick={() => handleCopy(`path:${item.id}`, item.dest_path)}
                >
                  {t.btnCopyPath}
                </ActionButton>
                {item.sha256 && (
                  <ActionButton
                    variant="ghost"
                    size="xs"
                    visualState={copiedKey === `sha:${item.id}` ? "success" : "idle"}
                    onClick={() => handleCopy(`sha:${item.id}`, item.sha256!)}
                  >
                    {t.histCopyHash}
                  </ActionButton>
                )}
              </div>
            </div>
          ))}
        </div>
      )}

      <ConfirmDialog
        open={confirmClear}
        title={t.clearHistoryConfirmTitle}
        body={t.clearHistoryConfirmBody}
        confirmLabel={t.btnClearHistory}
        cancelLabel={t.btnCancelAction}
        danger
        busy={clearing}
        onConfirm={handleClear}
        onClose={() => setConfirmClear(false)}
      />
    </div>
  );
}
