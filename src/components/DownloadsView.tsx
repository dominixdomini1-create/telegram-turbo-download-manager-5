import React, { useMemo, useState } from "react";
import {
  AlertTriangle,
  Check,
  Copy,
  Download,
  FolderOpen,
  Info,
  Pause,
  Play,
  RotateCcw,
  Trash2,
  X,
} from "lucide-react";
import { useApp } from "../app/ctx";
import { fmtBytes, fmtChunkSize, fmtCountdown, fmtEta, fmtLatency, fmtSpeed } from "../app/format";
import { classifyFileType } from "../app/settingsLogic";
import { tauriApi, type JobView } from "../app/tauriBridge";
import { ActionButton } from "./ActionButton";
import { ConfirmDialog } from "./ConfirmDialog";

type FilterKey = "all" | "active" | "paused" | "completed" | "failed";

export function DownloadsView() {
  const { snap, t, lang, isTauri, refreshSnapshot, notify, setActiveTab } = useApp();
  const [filter, setFilter] = useState<FilterKey>("all");
  const [busyJobId, setBusyJobId] = useState<string | null>(null);
  const [bulkBusy, setBulkBusy] = useState<"pause" | "resume" | "cancel" | null>(null);
  const [confirmCancelAll, setConfirmCancelAll] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [detailJob, setDetailJob] = useState<JobView | null>(null);

  const jobs = snap?.jobs ?? [];

  const counts = useMemo(() => {
    return {
      all: jobs.length,
      active: jobs.filter((j) => j.status.status === "running" || j.status.status === "queued").length,
      paused: jobs.filter((j) => j.status.status === "paused").length,
      completed: jobs.filter((j) => j.status.status === "completed").length,
      failed: jobs.filter((j) => j.status.status === "failed" || j.status.status === "cancelled").length,
    };
  }, [jobs]);

  const filtered = useMemo(() => {
    return jobs.filter((j) => {
      switch (filter) {
        case "active":
          return j.status.status === "running" || j.status.status === "queued";
        case "paused":
          return j.status.status === "paused";
        case "completed":
          return j.status.status === "completed";
        case "failed":
          return j.status.status === "failed" || j.status.status === "cancelled";
        default:
          return true;
      }
    });
  }, [jobs, filter]);

  const runJobAction = async (id: string, fn: () => Promise<unknown>) => {
    if (!isTauri) {
      notify("info", t.runtimeDisconnectedBanner);
      return;
    }
    setBusyJobId(id);
    try {
      await fn();
      await refreshSnapshot();
    } catch (e) {
      notify("error", String(e));
    } finally {
      setBusyJobId(null);
    }
  };

  const handleBulk = async (action: "pause" | "resume" | "cancel") => {
    if (!isTauri) {
      notify("info", t.runtimeDisconnectedBanner);
      return;
    }
    setBulkBusy(action);
    try {
      if (action === "pause") await tauriApi.pauseAll();
      if (action === "resume") await tauriApi.resumeAll();
      if (action === "cancel") await tauriApi.cancelAll();
      await refreshSnapshot();
    } catch (e) {
      notify("error", String(e));
    } finally {
      setBulkBusy(null);
      setConfirmCancelAll(false);
    }
  };

  const handleCopyPath = async (id: string, path: string) => {
    try {
      await navigator.clipboard.writeText(path);
      setCopiedId(id);
      notify("success", t.bytesCopied);
      window.setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1800);
    } catch {
      notify("error", "Clipboard unavailable");
    }
  };

  const statusMeta = (job: JobView) => {
    switch (job.status.status) {
      case "running":
        return { label: t.statusRunning, color: "text-sky-600 dark:text-sky-400" };
      case "queued":
        return { label: t.statusQueued, color: "text-slate-600 dark:text-slate-400" };
      case "paused":
        return { label: t.statusPaused, color: "text-amber-600 dark:text-amber-400" };
      case "completed":
        return { label: t.statusCompleted, color: "text-emerald-600 dark:text-emerald-400" };
      case "failed":
        return { label: t.statusFailed, color: "text-rose-600 dark:text-rose-400" };
      case "cancelled":
        return { label: t.statusCancelled, color: "text-slate-500 dark:text-slate-400" };
    }
  };

  return (
    <div className="space-y-5">
      {/* Header & Global Controls */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold tracking-tight text-slate-900 dark:text-slate-50">
            {t.dlTitle}
          </h1>
          <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">{t.dlSubtitle}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <ActionButton
            variant="secondary"
            size="sm"
            visualState={bulkBusy === "pause" ? "loading" : "idle"}
            disabled={counts.active === 0 || bulkBusy !== null}
            icon={<Pause className="w-3.5 h-3.5" />}
            onClick={() => handleBulk("pause")}
          >
            {t.btnPauseAll}
          </ActionButton>
          <ActionButton
            variant="secondary"
            size="sm"
            visualState={bulkBusy === "resume" ? "loading" : "idle"}
            disabled={counts.paused + counts.failed === 0 || bulkBusy !== null}
            icon={<Play className="w-3.5 h-3.5" />}
            onClick={() => handleBulk("resume")}
          >
            {t.btnResumeAll}
          </ActionButton>
          <ActionButton
            variant="danger"
            size="sm"
            visualState={bulkBusy === "cancel" ? "loading" : "idle"}
            disabled={counts.active + counts.paused === 0 || bulkBusy !== null}
            icon={<X className="w-3.5 h-3.5" />}
            onClick={() => setConfirmCancelAll(true)}
          >
            {t.btnCancelAll}
          </ActionButton>
        </div>
      </div>

      {/* Filter Bar */}
      <div className="flex items-center gap-1 border-b border-slate-200 dark:border-slate-800 pb-2 overflow-x-auto">
        {(
          [
            ["all", t.filterAll, counts.all],
            ["active", t.filterActive, counts.active],
            ["paused", t.filterPaused, counts.paused],
            ["completed", t.filterCompleted, counts.completed],
            ["failed", t.filterFailed, counts.failed],
          ] as const
        ).map(([key, label, count]) => (
          <button
            key={key}
            type="button"
            onClick={() => setFilter(key)}
            className={`h-8 px-3 rounded-lg text-xs font-medium whitespace-nowrap shrink-0 flex items-center gap-1.5 transition-colors cursor-pointer ${
              filter === key
                ? "bg-sky-600 text-white dark:bg-sky-500 dark:text-slate-950"
                : "text-slate-600 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800/80"
            }`}
          >
            <span>{label}</span>
            <span className="tabular-nums opacity-80">({count})</span>
          </button>
        ))}
      </div>

      {/* Task List */}
      {filtered.length === 0 ? (
        <div className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] px-6 py-14 text-center">
          <Download className="w-9 h-9 mx-auto text-slate-300 dark:text-slate-700" />
          <p className="mt-3 text-sm font-medium text-slate-700 dark:text-slate-300">
            {t.dlEmptyTitle}
          </p>
          <p className="mt-1 text-xs text-slate-500 dark:text-slate-400 max-w-md mx-auto">
            {t.dlEmptyDesc}
          </p>
          <div className="mt-4">
            <ActionButton variant="primary" size="sm" onClick={() => setActiveTab("chats")}>
              {t.dashQuickBrowse}
            </ActionButton>
          </div>
        </div>
      ) : (
        <div className="space-y-3">
          {filtered.map((job) => {
            const p = job.progress;
            const total = p?.total_bytes ?? job.size_bytes;
            const done =
              job.status.status === "completed" ? total : (p?.done_bytes ?? 0);
            const pct = total > 0 ? Math.min(100, (done / total) * 100) : 0;
            const st = statusMeta(job);
            const isBusy = busyJobId === job.id;
            const category = classifyFileType(job.filename);
            const floodSecs = p?.flood_wait_remaining_secs ?? null;

            return (
              <article
                key={job.id}
                className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] p-4 space-y-3"
              >
                {/* Row 1: Title + Status + Actions */}
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2 min-w-0">
                      <h3
                        dir="auto"
                        className="text-sm font-semibold text-slate-900 dark:text-slate-100 truncate"
                      >
                        {job.filename}
                      </h3>
                    </div>
                    <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-500 dark:text-slate-400 tabular-nums">
                      <span className={`font-medium ${st.color}`}>{st.label}</span>
                      <span>·</span>
                      <span className="uppercase text-[11px]">{category}</span>
                      <span>·</span>
                      <span>
                        {fmtBytes(done)} / {fmtBytes(total)} ({pct.toFixed(1)}%)
                      </span>
                      <span>·</span>
                      <span>{fmtChunkSize(p?.chunk_size || job.chunk_size)}</span>
                      {p && p.dc > 0 && (
                        <>
                          <span>·</span>
                          <span>DC {p.dc}</span>
                        </>
                      )}
                    </div>
                  </div>

                  {/* Per-task action controls */}
                  <div className="flex flex-wrap items-center gap-1.5 shrink-0">
                    {(job.status.status === "running" || job.status.status === "queued") && (
                      <ActionButton
                        variant="secondary"
                        size="xs"
                        visualState={isBusy ? "loading" : "idle"}
                        icon={<Pause className="w-3.5 h-3.5" />}
                        onClick={() => runJobAction(job.id, () => tauriApi.pause(job.id))}
                      >
                        {t.btnPause}
                      </ActionButton>
                    )}
                    {(job.status.status === "paused" || job.status.status === "failed") && (
                      <ActionButton
                        variant="primary"
                        size="xs"
                        visualState={isBusy ? "loading" : "idle"}
                        icon={
                          job.status.status === "failed" ? (
                            <RotateCcw className="w-3.5 h-3.5" />
                          ) : (
                            <Play className="w-3.5 h-3.5" />
                          )
                        }
                        onClick={() => runJobAction(job.id, () => tauriApi.resume(job.id))}
                      >
                        {job.status.status === "failed" ? t.btnRetry : t.btnResume}
                      </ActionButton>
                    )}
                    {job.status.status !== "completed" && job.status.status !== "cancelled" && (
                      <ActionButton
                        variant="danger"
                        size="xs"
                        disabled={isBusy}
                        icon={<X className="w-3.5 h-3.5" />}
                        onClick={() => runJobAction(job.id, () => tauriApi.cancel(job.id))}
                      >
                        {t.btnCancel}
                      </ActionButton>
                    )}
                    <ActionButton
                      variant="ghost"
                      size="xs"
                      icon={<FolderOpen className="w-3.5 h-3.5" />}
                      aria-label={t.btnOpenFolder}
                      title={t.btnOpenFolder}
                      onClick={() => runJobAction(job.id, () => tauriApi.openFolder(job.dest_path))}
                    />
                    <ActionButton
                      variant="ghost"
                      size="xs"
                      visualState={copiedId === job.id ? "success" : "idle"}
                      icon={
                        copiedId === job.id ? (
                          <Check className="w-3.5 h-3.5" />
                        ) : (
                          <Copy className="w-3.5 h-3.5" />
                        )
                      }
                      aria-label={t.btnCopyPath}
                      title={t.btnCopyPath}
                      onClick={() => handleCopyPath(job.id, job.dest_path)}
                    />
                    <ActionButton
                      variant="ghost"
                      size="xs"
                      icon={<Info className="w-3.5 h-3.5" />}
                      aria-label={t.btnDetails}
                      title={t.btnDetails}
                      onClick={() => setDetailJob(job)}
                    />
                    {(job.status.status === "completed" ||
                      job.status.status === "cancelled" ||
                      job.status.status === "failed") && (
                      <ActionButton
                        variant="ghost"
                        size="xs"
                        disabled={isBusy}
                        icon={<Trash2 className="w-3.5 h-3.5" />}
                        aria-label={t.btnRemove}
                        title={t.btnRemove}
                        onClick={() => runJobAction(job.id, () => tauriApi.remove(job.id))}
                      />
                    )}
                  </div>
                </div>

                {/* Progress Bar */}
                <div className="w-full h-2 rounded-full bg-slate-100 dark:bg-slate-800 overflow-hidden">
                  <div
                    className={`h-full transition-all duration-200 ${
                      job.status.status === "failed"
                        ? "bg-rose-500"
                        : job.status.status === "completed"
                          ? "bg-emerald-500"
                          : job.status.status === "paused"
                            ? "bg-amber-500"
                            : "bg-sky-500"
                    }`}
                    style={{ width: `${pct}%` }}
                  />
                </div>

                {/* Telemetry Strip */}
                <div className="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-2 pt-0.5 text-xs tabular-nums">
                  <div>
                    <span className="text-slate-400 dark:text-slate-500 block text-[11px]">
                      {t.labelInstantSpeed}
                    </span>
                    <span className="font-mono font-medium text-slate-800 dark:text-slate-200">
                      {job.status.status === "running" ? fmtSpeed(p?.instant_bps ?? 0) : "—"}
                    </span>
                  </div>
                  <div>
                    <span className="text-slate-400 dark:text-slate-500 block text-[11px]">
                      {t.labelAvgSpeed}
                    </span>
                    <span className="font-mono font-medium text-slate-800 dark:text-slate-200">
                      {job.status.status === "completed"
                        ? fmtSpeed(job.status.avg_bps)
                        : fmtSpeed(p?.avg_bps ?? 0)}
                    </span>
                  </div>
                  <div>
                    <span className="text-slate-400 dark:text-slate-500 block text-[11px]">
                      {t.labelEta}
                    </span>
                    <span className="font-mono font-medium text-slate-800 dark:text-slate-200">
                      {job.status.status === "running" ? fmtEta(p?.eta_secs) : "—"}
                    </span>
                  </div>
                  <div>
                    <span className="text-slate-400 dark:text-slate-500 block text-[11px]">
                      {t.labelWorkers}
                    </span>
                    <span className="font-mono font-medium text-slate-800 dark:text-slate-200">
                      {p ? `${p.workers_active} / ${p.workers_target}` : `0 / ${job.worker_grant}`}
                    </span>
                  </div>
                  <div>
                    <span className="text-slate-400 dark:text-slate-500 block text-[11px]">
                      {t.labelChunks}
                    </span>
                    <span className="font-mono font-medium text-slate-800 dark:text-slate-200">
                      {p ? `${p.chunks_done} / ${p.chunks_total}` : "—"}
                    </span>
                  </div>
                  <div>
                    <span className="text-slate-400 dark:text-slate-500 block text-[11px]">
                      {t.labelLatency}
                    </span>
                    <span className="font-mono font-medium text-slate-800 dark:text-slate-200">
                      {fmtLatency(p?.avg_latency_ms ?? 0)}
                    </span>
                  </div>
                </div>

                {/* FloodWait Warning */}
                {floodSecs != null && floodSecs > 0 && (
                  <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200 flex items-center gap-2 tabular-nums">
                    <AlertTriangle className="w-3.5 h-3.5 shrink-0 text-amber-500" />
                    <span>
                      {t.floodWaitTitle} — {t.floodWaitCountdownPrefix}{" "}
                      {fmtCountdown(floodSecs, lang)}
                    </span>
                  </div>
                )}

                {/* Failure Message */}
                {job.status.status === "failed" && (
                  <div className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-700 dark:text-rose-300 flex items-start gap-2">
                    <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                    <span className="break-words">
                      [{job.status.code}] {job.status.message}
                    </span>
                  </div>
                )}
              </article>
            );
          })}
        </div>
      )}

      {/* Cancel All Confirmation */}
      <ConfirmDialog
        open={confirmCancelAll}
        title={t.cancelAllConfirmTitle}
        body={t.cancelAllConfirmBody}
        confirmLabel={t.btnCancelAll}
        cancelLabel={t.btnCancelAction}
        danger
        busy={bulkBusy === "cancel"}
        onConfirm={() => handleBulk("cancel")}
        onClose={() => setConfirmCancelAll(false)}
      />

      {/* Task Details Modal */}
      {detailJob && (
        <div
          role="dialog"
          aria-modal="true"
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/60 backdrop-blur-[2px] p-4"
          onClick={(e) => {
            if (e.target === e.currentTarget) setDetailJob(null);
          }}
        >
          <div className="w-full max-w-lg rounded-xl border border-slate-200 dark:border-slate-800 bg-white dark:bg-[#131924] shadow-2xl overflow-hidden">
            <div className="px-5 py-4 border-b border-slate-200 dark:border-slate-800 flex items-center justify-between gap-2">
              <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                {t.detailsModalTitle}
              </h2>
              <button
                type="button"
                onClick={() => setDetailJob(null)}
                className="p-1 rounded-md text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 cursor-pointer"
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <dl className="p-5 space-y-2.5 text-xs">
              <div>
                <dt className="text-slate-500 dark:text-slate-400">{t.labelDestination}</dt>
                <dd dir="ltr" className="mt-0.5 font-mono text-slate-800 dark:text-slate-200 break-all">
                  {detailJob.dest_path}
                </dd>
              </div>
              <div className="grid grid-cols-2 gap-3 pt-1">
                <div>
                  <dt className="text-slate-500 dark:text-slate-400">{t.labelChunkSize}</dt>
                  <dd className="font-mono font-medium text-slate-800 dark:text-slate-200">
                    {fmtChunkSize(detailJob.chunk_size)} ({detailJob.chunk_size.toLocaleString()} B)
                  </dd>
                </div>
                <div>
                  <dt className="text-slate-500 dark:text-slate-400">{t.labelRequests}</dt>
                  <dd className="font-mono font-medium text-slate-800 dark:text-slate-200 tabular-nums">
                    {detailJob.progress?.requests ?? 0}
                  </dd>
                </div>
                <div>
                  <dt className="text-slate-500 dark:text-slate-400">{t.labelRetries}</dt>
                  <dd className="font-mono font-medium text-slate-800 dark:text-slate-200 tabular-nums">
                    {detailJob.progress?.retries ?? 0}
                  </dd>
                </div>
                <div>
                  <dt className="text-slate-500 dark:text-slate-400">{t.labelFailures}</dt>
                  <dd className="font-mono font-medium text-slate-800 dark:text-slate-200 tabular-nums">
                    {detailJob.progress?.failures ?? 0}
                  </dd>
                </div>
              </div>
            </dl>
            <div className="px-5 py-3 bg-slate-50 dark:bg-[#0f141d] border-t border-slate-200 dark:border-slate-800 flex justify-end">
              <ActionButton variant="secondary" size="sm" onClick={() => setDetailJob(null)}>
                {t.btnClose}
              </ActionButton>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
