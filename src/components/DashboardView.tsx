import React from "react";
import {
  Activity,
  ArrowDownToLine,
  CheckCircle2,
  Clock,
  Cpu,
  FolderOpen,
  Gauge,
  HardDrive,
  MessageSquare,
  Sliders,
  Zap,
} from "lucide-react";
import { useApp } from "../app/ctx";
import { fmtBytes, fmtChunkSize, fmtDate, fmtEta, fmtSpeed } from "../app/format";
import { tauriApi } from "../app/tauriBridge";
import { ActionButton } from "./ActionButton";

export function DashboardView() {
  const { auth, snap, settings, t, lang, setActiveTab, isTauri, notify } = useApp();

  const jobs = snap?.jobs ?? [];
  const history = snap?.history ?? [];
  const activeJobs = jobs.filter((j) => j.status.status === "running");
  const queuedJobs = jobs.filter((j) => j.status.status === "queued");
  const totalSpeed = snap?.total_speed_bps ?? 0;
  const activeWorkers = snap?.active_workers ?? 0;
  const workerBudget = snap?.global_workers_budget ?? settings.global_workers;
  const totalDownloaded = snap?.total_downloaded_bytes ?? 0;

  const kpis = [
    {
      label: t.kpiTotalSpeed,
      value: fmtSpeed(totalSpeed),
      sub: `${activeWorkers} / ${workerBudget} ${t.workersUnit}`,
      icon: <Gauge className="w-4 h-4 text-sky-500" />,
      accent: "text-sky-600 dark:text-sky-400",
    },
    {
      label: t.kpiActiveDownloads,
      value: String(activeJobs.length),
      sub: `${queuedJobs.length} ${t.kpiQueued}`,
      icon: <ArrowDownToLine className="w-4 h-4 text-emerald-500" />,
      accent: "text-slate-900 dark:text-white",
    },
    {
      label: t.kpiCompleted,
      value: String(history.length),
      sub: fmtBytes(totalDownloaded),
      icon: <CheckCircle2 className="w-4 h-4 text-emerald-500" />,
      accent: "text-slate-900 dark:text-white",
    },
    {
      label: t.kpiWorkers,
      value: `${activeWorkers} / ${workerBudget}`,
      sub: `${settings.worker_mode === "adaptive" ? t.setWorkerModeAdaptive : t.setWorkerModeFixed} · ${fmtChunkSize(settings.chunk_size_bytes)}`,
      icon: <Cpu className="w-4 h-4 text-amber-500" />,
      accent: "text-slate-900 dark:text-white",
    },
  ];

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

  return (
    <div className="space-y-6">
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold tracking-tight text-slate-900 dark:text-slate-50">
            {t.dashTitle}
          </h1>
          <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
            {t.dashSubtitle}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <ActionButton
            variant="primary"
            size="sm"
            icon={<MessageSquare className="w-3.5 h-3.5" />}
            onClick={() => setActiveTab("chats")}
          >
            {t.dashQuickBrowse}
          </ActionButton>
          <ActionButton
            variant="secondary"
            size="sm"
            icon={<Sliders className="w-3.5 h-3.5" />}
            onClick={() => setActiveTab("settings")}
          >
            {t.dashQuickSettings}
          </ActionButton>
        </div>
      </div>

      {/* Telegram connection prompt when not signed in */}
      {auth.step !== "ready" && (
        <div className="rounded-xl border border-sky-500/25 bg-sky-500/5 dark:bg-sky-500/8 px-5 py-4 flex flex-wrap items-center justify-between gap-4">
          <div className="flex items-start gap-3">
            <div className="p-2 rounded-lg bg-sky-500/15 text-sky-600 dark:text-sky-400 shrink-0 mt-0.5">
              <Zap className="w-4 h-4" />
            </div>
            <div>
              <p className="text-sm font-medium text-slate-900 dark:text-slate-100">
                {t.authConnectTitle}
              </p>
              <p className="text-xs text-slate-600 dark:text-slate-400 mt-0.5">
                {t.dashConnectPrompt}
              </p>
            </div>
          </div>
          <ActionButton
            variant="primary"
            size="sm"
            onClick={() => setActiveTab("chats")}
          >
            {t.authSignInAction}
          </ActionButton>
        </div>
      )}

      {/* 4 KPI Summary Cards */}
      <div className="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-4">
        {kpis.map((kpi) => (
          <div
            key={kpi.label}
            className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] p-4 flex flex-col justify-between gap-3"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-slate-500 dark:text-slate-400">
                {kpi.label}
              </span>
              {kpi.icon}
            </div>
            <div>
              <div
                dir="ltr"
                className={`text-2xl font-semibold tabular-nums tracking-tight inline-block ${kpi.accent}`}
              >
                {kpi.value}
              </div>
              <div className="mt-1 text-xs text-slate-500 dark:text-slate-400 tabular-nums truncate">
                {kpi.sub}
              </div>
            </div>
          </div>
        ))}
      </div>

      {/* Main 2-column content: Active Transfers + Engine Summary & Recent History */}
      <div className="grid grid-cols-1 xl:grid-cols-3 gap-6">
        {/* Active Transfers (2 cols) */}
        <section className="xl:col-span-2 rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] overflow-hidden">
          <div className="px-5 py-3.5 border-b border-slate-200/80 dark:border-slate-800/80 flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Activity className="w-4 h-4 text-sky-500" />
              <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                {t.dashActiveSection}
              </h2>
              <span className="text-xs text-slate-500 dark:text-slate-400 tabular-nums">
                ({activeJobs.length + queuedJobs.length})
              </span>
            </div>
            <ActionButton
              variant="ghost"
              size="xs"
              onClick={() => setActiveTab("downloads")}
            >
              {t.dashQuickDownloads}
            </ActionButton>
          </div>

          {activeJobs.length === 0 && queuedJobs.length === 0 ? (
            <div className="px-6 py-12 text-center">
              <ArrowDownToLine className="w-8 h-8 mx-auto text-slate-300 dark:text-slate-700" />
              <p className="mt-3 text-sm font-medium text-slate-700 dark:text-slate-300">
                {t.dashNoActiveTitle}
              </p>
              <p className="mt-1 text-xs text-slate-500 dark:text-slate-400 max-w-md mx-auto">
                {t.dashNoActiveDesc}
              </p>
              <div className="mt-4 flex justify-center">
                <ActionButton
                  variant="secondary"
                  size="sm"
                  icon={<MessageSquare className="w-3.5 h-3.5" />}
                  onClick={() => setActiveTab("chats")}
                >
                  {t.dashQuickBrowse}
                </ActionButton>
              </div>
            </div>
          ) : (
            <div className="divide-y divide-slate-200/70 dark:divide-slate-800/70">
              {[...activeJobs, ...queuedJobs].slice(0, 6).map((job) => {
                const p = job.progress;
                const done = p?.done_bytes ?? 0;
                const total = p?.total_bytes ?? job.size_bytes;
                const pct = total > 0 ? Math.min(100, (done / total) * 100) : 0;
                return (
                  <div key={job.id} className="px-5 py-3.5 space-y-2">
                    <div className="flex items-center justify-between gap-3">
                      <span
                        dir="auto"
                        className="text-sm font-medium text-slate-900 dark:text-slate-100 truncate"
                      >
                        {job.filename}
                      </span>
                      <span className="text-xs font-mono tabular-nums text-sky-600 dark:text-sky-400 shrink-0">
                        {job.status.status === "running"
                          ? fmtSpeed(p?.instant_bps ?? 0)
                          : t.statusQueued}
                      </span>
                    </div>
                    <div className="w-full h-1.5 rounded-full bg-slate-100 dark:bg-slate-800 overflow-hidden">
                      <div
                        className="h-full bg-sky-500 transition-all duration-200"
                        style={{ width: `${pct}%` }}
                      />
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-slate-500 dark:text-slate-400 tabular-nums">
                      <span>
                        {fmtBytes(done)} / {fmtBytes(total)} · {pct.toFixed(1)}%
                      </span>
                      <span>
                        {p?.workers_active ?? 0}/{p?.workers_target ?? job.worker_grant}{" "}
                        {t.workersUnit} · {fmtChunkSize(job.chunk_size)} · {t.labelEta}:{" "}
                        {fmtEta(p?.eta_secs)}
                      </span>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>

        {/* Right column: Engine Configuration Summary + Recent Completed */}
        <div className="space-y-6">
          <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] p-5 space-y-3">
            <div className="flex items-center justify-between">
              <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100 flex items-center gap-2">
                <HardDrive className="w-4 h-4 text-slate-400" />
                {t.dashEngineSummary}
              </h2>
              <ActionButton
                variant="ghost"
                size="xs"
                onClick={() => setActiveTab("settings")}
              >
                {t.navSettings}
              </ActionButton>
            </div>
            <dl className="space-y-2 text-xs">
              <div className="flex items-center justify-between py-1 border-b border-slate-100 dark:border-slate-800/60">
                <dt className="text-slate-500 dark:text-slate-400">{t.labelChunkSize}</dt>
                <dd
                  dir="ltr"
                  className="font-mono font-medium text-slate-800 dark:text-slate-200 tabular-nums"
                >
                  {fmtChunkSize(settings.chunk_size_bytes)}
                </dd>
              </div>
              <div className="flex items-center justify-between py-1 border-b border-slate-100 dark:border-slate-800/60">
                <dt className="text-slate-500 dark:text-slate-400">{t.setWorkerModeLabel}</dt>
                <dd className="font-medium text-slate-800 dark:text-slate-200">
                  {settings.worker_mode === "adaptive"
                    ? `${t.setWorkerModeAdaptive} (${settings.adaptive_min_workers}–${settings.adaptive_max_workers})`
                    : `${t.setWorkerModeFixed} (${settings.fixed_workers})`}
                </dd>
              </div>
              <div className="flex items-center justify-between py-1 border-b border-slate-100 dark:border-slate-800/60">
                <dt className="text-slate-500 dark:text-slate-400">{t.setGlobalWorkersLabel}</dt>
                <dd
                  dir="ltr"
                  className="font-mono font-medium text-slate-800 dark:text-slate-200 tabular-nums"
                >
                  {settings.global_workers}
                </dd>
              </div>
              <div className="flex items-center justify-between py-1 border-b border-slate-100 dark:border-slate-800/60">
                <dt className="text-slate-500 dark:text-slate-400">{t.setConcurrentLabel}</dt>
                <dd
                  dir="ltr"
                  className="font-mono font-medium text-slate-800 dark:text-slate-200 tabular-nums"
                >
                  {settings.max_concurrent}
                </dd>
              </div>
              <div className="flex items-center justify-between py-1">
                <dt className="text-slate-500 dark:text-slate-400">{t.setVerifyShaLabel}</dt>
                <dd dir="ltr" className="font-medium text-slate-800 dark:text-slate-200">
                  {settings.verify_sha256 ? "SHA-256" : "—"}
                </dd>
              </div>
            </dl>
          </section>

          <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] overflow-hidden">
            <div className="px-5 py-3.5 border-b border-slate-200/80 dark:border-slate-800/80 flex items-center justify-between">
              <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100 flex items-center gap-2">
                <Clock className="w-4 h-4 text-slate-400" />
                {t.dashRecentCompleted}
              </h2>
              <ActionButton variant="ghost" size="xs" onClick={() => setActiveTab("history")}>
                {t.navHistory}
              </ActionButton>
            </div>
            {history.length === 0 ? (
              <p className="px-5 py-6 text-xs text-slate-500 dark:text-slate-400 text-center">
                {t.histEmptyTitle}
              </p>
            ) : (
              <div className="divide-y divide-slate-200/70 dark:divide-slate-800/70">
                {history.slice(0, 4).map((item) => (
                  <div
                    key={item.id}
                    className="px-5 py-3 flex items-center justify-between gap-3"
                  >
                    <div className="min-w-0">
                      <div
                        dir="auto"
                        className="text-xs font-medium text-slate-900 dark:text-slate-100 truncate"
                      >
                        {item.filename}
                      </div>
                      <div className="text-[11px] text-slate-500 dark:text-slate-400 tabular-nums mt-0.5">
                        {fmtBytes(item.size_bytes)} · {fmtDate(item.completed_at, lang)}
                      </div>
                    </div>
                    <ActionButton
                      variant="ghost"
                      size="xs"
                      icon={<FolderOpen className="w-3.5 h-3.5" />}
                      aria-label={t.btnOpenFolder}
                      onClick={() => handleOpenFolder(item.dest_path)}
                    />
                  </div>
                ))}
              </div>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
