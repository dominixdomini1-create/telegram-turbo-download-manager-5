import React, { useMemo, useState } from "react";
import {
  Activity,
  AlertTriangle,
  Check,
  Copy,
  Cpu,
  Gauge,
  RefreshCw,
  Terminal,
  Timer,
} from "lucide-react";
import { useApp } from "../app/ctx";
import { fmtChunkSize, fmtLatency, fmtSpeed } from "../app/format";
import { ActionButton } from "./ActionButton";

type LogFilter = "all" | "error" | "warn" | "info" | "debug";

function classifyLogLine(line: string): Exclude<LogFilter, "all"> {
  const trimmed = line.trimStart();
  if (trimmed.startsWith("ERROR")) return "error";
  if (trimmed.startsWith("WARN")) return "warn";
  if (trimmed.startsWith("DEBUG")) return "debug";
  return "info";
}

export function PerformanceMonitorView() {
  const { snap, settings, t, throughputHistory, notify } = useApp();
  const [logFilter, setLogFilter] = useState<LogFilter>("all");
  const [copiedLogs, setCopiedLogs] = useState(false);

  const jobs = snap?.jobs ?? [];
  const activeTasks = jobs.filter(
    (j) => j.status.status === "running" || j.status.status === "queued"
  );
  const totalSpeed = snap?.total_speed_bps ?? 0;
  const activeWorkers = snap?.active_workers ?? 0;
  const budget = snap?.global_workers_budget ?? settings.global_workers;
  const totalRequests = snap?.total_requests ?? 0;
  const totalRetries = snap?.total_retries ?? 0;
  const totalFailures = snap?.total_failures ?? 0;
  const avgLatency = snap?.avg_latency_ms ?? 0;
  const logs = snap?.logs ?? [];

  const filteredLogs = useMemo(() => {
    if (logFilter === "all") return logs;
    return logs.filter((line) => classifyLogLine(line) === logFilter);
  }, [logs, logFilter]);

  // Compute SVG polyline / area path from REAL recorded throughputHistory samples only
  const chartData = useMemo(() => {
    const pts = throughputHistory;
    if (pts.length < 2) return null;
    const peak = Math.max(...pts.map((p) => p.bps), 1);
    const hasTraffic = pts.some((p) => p.bps > 0);
    const width = 640;
    const height = 160;
    const padY = 12;
    const usableH = height - padY * 2;
    const coords = pts.map((p, idx) => {
      const x = (idx / Math.max(1, pts.length - 1)) * width;
      const y = height - padY - (p.bps / peak) * usableH;
      return { x, y };
    });
    const linePath = coords
      .map((c, idx) => `${idx === 0 ? "M" : "L"} ${c.x.toFixed(1)} ${c.y.toFixed(1)}`)
      .join(" ");
    const areaPath = `${linePath} L ${width} ${height} L 0 ${height} Z`;
    return { width, height, peak, hasTraffic, linePath, areaPath };
  }, [throughputHistory]);

  const handleCopyLogs = async () => {
    try {
      await navigator.clipboard.writeText(filteredLogs.join("\n"));
      setCopiedLogs(true);
      notify("success", t.bytesCopied);
      window.setTimeout(() => setCopiedLogs(false), 1800);
    } catch {
      notify("error", "Clipboard unavailable");
    }
  };

  return (
    <div className="space-y-6">
      <div>
        <h1 className="text-xl font-semibold tracking-tight text-slate-900 dark:text-slate-50">
          {t.perfTitle}
        </h1>
        <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
          {t.perfSubtitle}
        </p>
      </div>

      {/* Live Metrics Grid (6 genuine engine metrics) */}
      <div className="grid grid-cols-2 lg:grid-cols-3 xl:grid-cols-6 gap-3">
        {[
          {
            label: t.kpiTotalSpeed,
            value: fmtSpeed(totalSpeed),
            icon: <Gauge className="w-3.5 h-3.5 text-sky-500" />,
          },
          {
            label: t.kpiWorkers,
            value: `${activeWorkers} / ${budget}`,
            icon: <Cpu className="w-3.5 h-3.5 text-emerald-500" />,
          },
          {
            label: t.perfRequests,
            value: totalRequests.toLocaleString(),
            icon: <Activity className="w-3.5 h-3.5 text-slate-400" />,
          },
          {
            label: t.perfRetries,
            value: totalRetries.toLocaleString(),
            icon: <RefreshCw className="w-3.5 h-3.5 text-amber-500" />,
          },
          {
            label: t.perfFailures,
            value: totalFailures.toLocaleString(),
            icon: <AlertTriangle className="w-3.5 h-3.5 text-rose-500" />,
          },
          {
            label: t.perfAvgLatency,
            value: fmtLatency(avgLatency),
            icon: <Timer className="w-3.5 h-3.5 text-sky-500" />,
          },
        ].map((m) => (
          <div
            key={m.label}
            className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] p-3.5 space-y-2"
          >
            <div className="flex items-center justify-between gap-1">
              <span className="text-[11px] font-medium text-slate-500 dark:text-slate-400 truncate">
                {m.label}
              </span>
              {m.icon}
            </div>
            <div
              dir="ltr"
              className="text-base font-semibold font-mono tabular-nums text-slate-900 dark:text-slate-100 inline-block"
            >
              {m.value}
            </div>
          </div>
        ))}
      </div>

      {/* Live Throughput Chart */}
      <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] p-5 space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
            {t.perfThroughputChart}
          </h2>
          {chartData?.hasTraffic && (
            <span className="text-xs font-mono tabular-nums text-slate-500 dark:text-slate-400">
              Peak: {fmtSpeed(chartData.peak)}
            </span>
          )}
        </div>

        {!settings.perf_monitoring ? (
          <p className="py-10 text-center text-xs text-slate-500 dark:text-slate-400">
            {t.perfDisabledNote}
          </p>
        ) : !chartData || !chartData.hasTraffic ? (
          <div className="py-10 text-center rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-dashed border-slate-200 dark:border-slate-800">
            <Activity className="w-6 h-6 mx-auto text-slate-300 dark:text-slate-700" />
            <p className="mt-2 text-xs text-slate-500 dark:text-slate-400 max-w-md mx-auto">
              {t.perfNoTraffic}
            </p>
          </div>
        ) : (
          <div className="w-full overflow-hidden rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/70 dark:border-slate-800/70 p-2">
            <svg
              viewBox={`0 0 ${chartData.width} ${chartData.height}`}
              className="w-full h-40 block"
              preserveAspectRatio="none"
              role="img"
              aria-label={t.perfThroughputChart}
            >
              <defs>
                <linearGradient id="turboSpeedGrad" x1="0" y1="0" x2="0" y2="1">
                  <stop offset="0%" stopColor="#0ea5e9" stopOpacity="0.32" />
                  <stop offset="100%" stopColor="#0ea5e9" stopOpacity="0.02" />
                </linearGradient>
              </defs>
              <path d={chartData.areaPath} fill="url(#turboSpeedGrad)" />
              <path
                d={chartData.linePath}
                fill="none"
                stroke="#0ea5e9"
                strokeWidth="2"
                strokeLinejoin="round"
                strokeLinecap="round"
              />
            </svg>
          </div>
        )}
      </section>

      {/* Per-Task Worker Allocation */}
      <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] overflow-hidden">
        <div className="px-5 py-3.5 border-b border-slate-200/80 dark:border-slate-800/80 flex items-center justify-between">
          <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
            {t.perfWorkerAllocation}
          </h2>
          <span className="text-xs tabular-nums text-slate-500 dark:text-slate-400 inline-flex items-center gap-1">
            <span dir="ltr" className="font-mono">
              {`${activeWorkers} / ${budget}`}
            </span>
            <span>{t.workersUnit}</span>
          </span>
        </div>

        {activeTasks.length === 0 ? (
          <p className="px-5 py-8 text-center text-xs text-slate-500 dark:text-slate-400">
            {t.perfNoActiveTasks}
          </p>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-xs">
              <thead>
                <tr className="border-b border-slate-200/80 dark:border-slate-800/80 text-slate-500 dark:text-slate-400 text-start">
                  <th className="py-2.5 px-4 font-medium text-start">{t.navDownloads}</th>
                  <th className="py-2.5 px-3 font-medium text-start">{t.labelChunkSize}</th>
                  <th className="py-2.5 px-3 font-medium text-start">{t.labelWorkers}</th>
                  <th className="py-2.5 px-3 font-medium text-start">{t.labelInstantSpeed}</th>
                  <th className="py-2.5 px-3 font-medium text-start">{t.labelLatency}</th>
                  <th className="py-2.5 px-4 font-medium text-start">{t.labelRetries}</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-slate-100 dark:divide-slate-800/60 tabular-nums">
                {activeTasks.map((job) => (
                  <tr key={job.id}>
                    <td
                      dir="auto"
                      className="py-2.5 px-4 font-medium text-slate-900 dark:text-slate-100 max-w-[260px] truncate"
                    >
                      {job.filename}
                    </td>
                    <td className="py-2.5 px-3 font-mono text-slate-600 dark:text-slate-300">
                      <span dir="ltr" className="inline-block">
                        {fmtChunkSize(job.chunk_size)}
                      </span>
                    </td>
                    <td className="py-2.5 px-3 font-mono text-sky-600 dark:text-sky-400">
                      <span dir="ltr" className="inline-block">
                        {`${job.progress?.workers_active ?? 0} / ${job.progress?.workers_target ?? job.worker_grant}`}
                      </span>
                    </td>
                    <td className="py-2.5 px-3 font-mono text-slate-700 dark:text-slate-200">
                      <span dir="ltr" className="inline-block">
                        {fmtSpeed(job.progress?.instant_bps ?? 0)}
                      </span>
                    </td>
                    <td className="py-2.5 px-3 font-mono text-slate-600 dark:text-slate-300">
                      <span dir="ltr" className="inline-block">
                        {fmtLatency(job.progress?.avg_latency_ms ?? 0)}
                      </span>
                    </td>
                    <td className="py-2.5 px-4 font-mono text-slate-600 dark:text-slate-300">
                      {job.progress?.retries ?? 0}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      {/* Sanitized Engine Event Log */}
      <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] overflow-hidden">
        <div className="px-5 py-3 border-b border-slate-200/80 dark:border-slate-800/80 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Terminal className="w-4 h-4 text-slate-400" />
            <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
              {t.perfLogsTitle}
            </h2>
          </div>
          <div className="flex items-center gap-1.5">
            {(["all", "error", "warn", "info", "debug"] as const).map((lvl) => (
              <button
                key={lvl}
                type="button"
                onClick={() => setLogFilter(lvl)}
                className={`h-7 px-2 rounded-md text-[11px] font-medium uppercase cursor-pointer transition-colors ${
                  logFilter === lvl
                    ? "bg-sky-600 text-white dark:bg-sky-500 dark:text-slate-950"
                    : "text-slate-500 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800"
                }`}
              >
                {lvl === "all" ? t.perfLogFilterAll : lvl}
              </button>
            ))}
            <ActionButton
              variant="ghost"
              size="xs"
              visualState={copiedLogs ? "success" : "idle"}
              icon={copiedLogs ? <Check className="w-3.5 h-3.5" /> : <Copy className="w-3.5 h-3.5" />}
              disabled={filteredLogs.length === 0}
              onClick={handleCopyLogs}
            >
              {t.perfCopyLogs}
            </ActionButton>
          </div>
        </div>
        <div
          dir="ltr"
          className="max-h-60 overflow-y-auto bg-slate-50 dark:bg-[#0c1017] p-4 font-mono text-[11px] leading-relaxed space-y-1 text-slate-700 dark:text-slate-300"
        >
          {filteredLogs.length === 0 ? (
            <div className="text-slate-400 dark:text-slate-500">—</div>
          ) : (
            filteredLogs
              .slice()
              .reverse()
              .map((line, i) => {
                const sev = classifyLogLine(line);
                const color =
                  sev === "error"
                    ? "text-rose-600 dark:text-rose-400"
                    : sev === "warn"
                      ? "text-amber-600 dark:text-amber-300"
                      : sev === "debug"
                        ? "text-slate-400 dark:text-slate-500"
                        : "text-slate-700 dark:text-slate-300";
                return (
                  <div key={i} className={`break-all ${color}`}>
                    {line}
                  </div>
                );
              })
          )}
        </div>
      </section>
    </div>
  );
}
