import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Cpu,
  Download,
  FolderOpen,
  Info,
  Moon,
  RotateCcw,
  Save,
  ShieldCheck,
  Sliders,
  Sun,
  Trash2,
  Undo2,
  Wrench,
} from "lucide-react";
import { useApp } from "../app/ctx";
import {
  areSettingsEqual,
  CHUNK_SIZE_OPTIONS,
  computeWorkerAllocation,
  DEFAULT_SETTINGS,
  reconcileDraftWithPersisted,
  validateSettings,
} from "../app/settingsLogic";
import { tauriApi, type AppSettings, type LogLevel } from "../app/tauriBridge";
import { ActionButton } from "./ActionButton";
import { ConfirmDialog } from "./ConfirmDialog";

type SettingsSection = "general" | "downloads" | "performance" | "advanced";

export function SettingsView() {
  const {
    settings,
    settingsLoadError,
    applySettings,
    reloadSettings,
    sessionDiagnostics,
    refreshSessionDiagnostics,
    setAuth,
    clearTelegramCache,
    refreshSnapshot,
    t,
    isTauri,
    notify,
  } = useApp();
  const [section, setSection] = useState<SettingsSection>("performance");
  const [draft, setDraft] = useState<AppSettings>(settings);
  const prevPersistedRef = useRef<AppSettings>(settings);
  const [saveState, setSaveState] = useState<"idle" | "loading" | "success" | "error">("idle");
  const [backendError, setBackendError] = useState<string | null>(null);
  const [confirmDeleteAll, setConfirmDeleteAll] = useState(false);
  const [deletingAll, setDeletingAll] = useState(false);

  // Reconcile draft cleanly when persisted settings actually change externally
  // (e.g., startup hydration or sidebar theme/language toggle) WITHOUT wiping unsaved edits.
  useEffect(() => {
    const prevPersisted = prevPersistedRef.current;
    if (areSettingsEqual(prevPersisted, settings)) {
      return;
    }
    setDraft((cur) => reconcileDraftWithPersisted(cur, prevPersisted, settings));
    prevPersistedRef.current = settings;
  }, [settings]);

  const isDirty = useMemo(() => !areSettingsEqual(draft, settings), [draft, settings]);

  const validationErrors = useMemo(() => validateSettings(draft), [draft]);

  const errorMessageForCode = (code: string) => {
    switch (code) {
      case "empty_download_dir":
        return t.errEmptyDir;
      case "unsafe_download_dir":
        return t.errUnsafeDir;
      case "invalid_max_concurrent":
        return t.errInvalidConcurrent;
      case "invalid_global_workers":
        return t.errInvalidGlobalWorkers;
      case "invalid_chunk_size":
        return t.errInvalidChunkSize;
      case "invalid_fixed_workers":
        return t.errInvalidFixedWorkers;
      case "invalid_adaptive_min":
      case "invalid_adaptive_max":
      case "min_gt_max":
        return t.errInvalidAdaptiveBounds;
      case "invalid_max_retries":
        return t.errInvalidRetries;
      default:
        return code;
    }
  };

  const alloc1 = computeWorkerAllocation(
    draft.global_workers,
    1,
    draft.worker_mode,
    draft.fixed_workers,
    draft.adaptive_max_workers
  );
  const alloc2 = computeWorkerAllocation(
    draft.global_workers,
    2,
    draft.worker_mode,
    draft.fixed_workers,
    draft.adaptive_max_workers
  );
  const alloc3 = computeWorkerAllocation(
    draft.global_workers,
    3,
    draft.worker_mode,
    draft.fixed_workers,
    draft.adaptive_max_workers
  );

  const handleBrowse = async () => {
    if (!isTauri) {
      notify("info", t.runtimeDisconnectedBanner);
      return;
    }
    try {
      const picked = await tauriApi.pickDirectory();
      if (picked) {
        setDraft((prev) => ({ ...prev, download_dir: picked }));
      }
    } catch (e) {
      notify("error", String(e));
    }
  };

  const handleSave = async () => {
    setBackendError(null);
    if (validationErrors.length > 0) {
      setSaveState("error");
      return;
    }
    setSaveState("loading");
    try {
      const saved = await applySettings(draft);
      prevPersistedRef.current = saved;
      setDraft(saved);
      setSaveState("success");
      notify("success", t.setSavedOk);
      window.setTimeout(() => setSaveState("idle"), 2000);
    } catch (e) {
      const msg = String(e);
      setBackendError(msg);
      setSaveState("error");
      notify("error", msg);
    }
  };

  const handleDiscard = () => {
    setBackendError(null);
    setSaveState("idle");
    setDraft(settings);
    prevPersistedRef.current = settings;
  };

  const handleReset = () => {
    setBackendError(null);
    setDraft({
      ...DEFAULT_SETTINGS,
      download_dir: settings.download_dir || DEFAULT_SETTINGS.download_dir,
      language: draft.language,
      theme: draft.theme,
    });
  };

  const handleDeleteAllData = async () => {
    setDeletingAll(true);
    try {
      if (isTauri) {
        await tauriApi.authDeleteAllData();
        await reloadSettings();
        await refreshSessionDiagnostics();
        await refreshSnapshot();
      } else {
        try {
          localStorage.removeItem("telegram_turbo_v12_preview_settings");
          localStorage.removeItem("telegram_turbo_v11_preview_settings");
        } catch {
          // ignore storage errors
        }
        await reloadSettings();
      }
      clearTelegramCache();
      setAuth({ step: "disconnected" });
      notify("info", t.authDeleteAllDone);
    } catch (e) {
      notify("error", String(e));
    } finally {
      setDeletingAll(false);
      setConfirmDeleteAll(false);
    }
  };

  const tabs: { key: SettingsSection; label: string; icon: React.ReactNode }[] = [
    { key: "general", label: t.setTabGeneral, icon: <Sliders className="w-3.5 h-3.5" /> },
    { key: "downloads", label: t.setTabDownloads, icon: <Download className="w-3.5 h-3.5" /> },
    { key: "performance", label: t.setTabPerformance, icon: <Cpu className="w-3.5 h-3.5" /> },
    { key: "advanced", label: t.setTabAdvanced, icon: <Wrench className="w-3.5 h-3.5" /> },
  ];

  return (
    <div className="space-y-5 max-w-4xl">
      {/* Header + Save Action Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold tracking-tight text-slate-900 dark:text-slate-50">
            {t.setTitle}
          </h1>
          <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">{t.setSubtitle}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {isDirty && (
            <ActionButton
              variant="ghost"
              size="sm"
              icon={<Undo2 className="w-3.5 h-3.5" />}
              onClick={handleDiscard}
            >
              {t.btnDiscardChanges}
            </ActionButton>
          )}
          <ActionButton
            variant="secondary"
            size="sm"
            icon={<RotateCcw className="w-3.5 h-3.5" />}
            onClick={handleReset}
          >
            {t.btnResetDefaults}
          </ActionButton>
          <ActionButton
            variant="primary"
            size="sm"
            visualState={saveState}
            loadingLabel={t.btnSaving}
            successLabel={t.setSavedOk}
            disabled={validationErrors.length > 0 || !isDirty}
            icon={<Save className="w-3.5 h-3.5" />}
            onClick={handleSave}
          >
            {t.btnSaveSettings}
          </ActionButton>
        </div>
      </div>

      {/* Section Navigation */}
      <div className="flex items-center gap-1 border-b border-slate-200 dark:border-slate-800 pb-2 overflow-x-auto">
        {tabs.map((tab) => (
          <button
            key={tab.key}
            type="button"
            onClick={() => setSection(tab.key)}
            className={`h-8 px-3.5 rounded-lg text-xs font-medium whitespace-nowrap shrink-0 flex items-center gap-1.5 transition-colors cursor-pointer ${
              section === tab.key
                ? "bg-sky-600 text-white dark:bg-sky-500 dark:text-slate-950"
                : "text-slate-600 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800/80"
            }`}
          >
            {tab.icon}
            <span>{tab.label}</span>
          </button>
        ))}
        <span className="ms-auto text-[11px] text-slate-500 dark:text-slate-400 px-2 whitespace-nowrap">
          {isDirty ? t.setUnsavedHint : t.setCleanHint}
        </span>
      </div>

      {/* Validation / Backend Error Alert */}
      {(validationErrors.length > 0 || backendError || settingsLoadError) && (
        <div
          role="alert"
          className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-4 py-3 text-xs text-rose-700 dark:text-rose-300 space-y-1"
        >
          {validationErrors.map((err) => (
            <div key={`${err.field}-${err.code}`} className="flex items-center gap-2">
              <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
              <span>{errorMessageForCode(err.code)}</span>
            </div>
          ))}
          {backendError && (
            <div className="flex items-center gap-2">
              <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
              <span>{backendError}</span>
            </div>
          )}
          {settingsLoadError && !backendError && (
            <div className="flex items-center gap-2">
              <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
              <span>{settingsLoadError}</span>
            </div>
          )}
        </div>
      )}

      {/* SECTION: GENERAL */}
      {section === "general" && (
        <div className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] divide-y divide-slate-200/70 dark:divide-slate-800/70">
          {/* Language */}
          <div className="p-5 flex flex-wrap items-center justify-between gap-4">
            <div>
              <h2 className="text-sm font-medium text-slate-900 dark:text-slate-100">
                {t.setLanguageLabel}
              </h2>
              <p className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                {t.setLanguageDesc}
              </p>
            </div>
            <div className="flex items-center gap-1.5">
              {(
                [
                  ["ar", "العربية (RTL)"],
                  ["en", "English (LTR)"],
                ] as const
              ).map(([code, label]) => (
                <button
                  key={code}
                  type="button"
                  onClick={() => setDraft((prev) => ({ ...prev, language: code }))}
                  className={`h-8 px-3 rounded-lg text-xs font-medium border transition-colors cursor-pointer ${
                    draft.language === code
                      ? "bg-sky-600 text-white border-sky-500 dark:bg-sky-500 dark:text-slate-950"
                      : "bg-slate-50 dark:bg-[#0c1017] text-slate-700 dark:text-slate-300 border-slate-200 dark:border-slate-700"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          {/* Theme */}
          <div className="p-5 flex flex-wrap items-center justify-between gap-4">
            <div>
              <h2 className="text-sm font-medium text-slate-900 dark:text-slate-100">
                {t.setThemeLabel}
              </h2>
            </div>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => setDraft((prev) => ({ ...prev, theme: "dark" }))}
                className={`h-8 px-3 rounded-lg text-xs font-medium border flex items-center gap-1.5 transition-colors cursor-pointer ${
                  draft.theme === "dark"
                    ? "bg-sky-600 text-white border-sky-500 dark:bg-sky-500 dark:text-slate-950"
                    : "bg-slate-50 dark:bg-[#0c1017] text-slate-700 dark:text-slate-300 border-slate-200 dark:border-slate-700"
                }`}
              >
                <Moon className="w-3.5 h-3.5" />
                {t.setThemeDark}
              </button>
              <button
                type="button"
                onClick={() => setDraft((prev) => ({ ...prev, theme: "light" }))}
                className={`h-8 px-3 rounded-lg text-xs font-medium border flex items-center gap-1.5 transition-colors cursor-pointer ${
                  draft.theme === "light"
                    ? "bg-sky-600 text-white border-sky-500 dark:bg-sky-500 dark:text-slate-950"
                    : "bg-slate-50 dark:bg-[#0c1017] text-slate-700 dark:text-slate-300 border-slate-200 dark:border-slate-700"
                }`}
              >
                <Sun className="w-3.5 h-3.5" />
                {t.setThemeLight}
              </button>
            </div>
          </div>

          {/* Notifications */}
          <label className="p-5 flex items-center justify-between gap-4 cursor-pointer">
            <div>
              <span className="text-sm font-medium text-slate-900 dark:text-slate-100 block">
                {t.setNotificationsLabel}
              </span>
              <span className="text-xs text-slate-500 dark:text-slate-400 mt-0.5 block">
                {t.setNotificationsDesc}
              </span>
            </div>
            <input
              type="checkbox"
              checked={draft.notifications}
              onChange={(e) => setDraft((prev) => ({ ...prev, notifications: e.target.checked }))}
              className="w-4 h-4 accent-sky-600 rounded cursor-pointer"
            />
          </label>
        </div>
      )}

      {/* SECTION: DOWNLOADS */}
      {section === "downloads" && (
        <div className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] divide-y divide-slate-200/70 dark:divide-slate-800/70">
          {/* Download Destination */}
          <div className="p-5 space-y-2.5">
            <div>
              <h2 className="text-sm font-medium text-slate-900 dark:text-slate-100">
                {t.setDownloadDirLabel}
              </h2>
              <p className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                {t.setDownloadDirDesc}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <input
                type="text"
                dir="ltr"
                value={draft.download_dir}
                onChange={(e) => setDraft((prev) => ({ ...prev, download_dir: e.target.value }))}
                className="flex-1 min-w-[220px] h-9 px-3 rounded-lg text-xs font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700/80 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
              />
              <ActionButton
                variant="secondary"
                size="sm"
                icon={<FolderOpen className="w-3.5 h-3.5" />}
                onClick={handleBrowse}
              >
                {t.btnBrowseFolder}
              </ActionButton>
            </div>
          </div>

          {/* Max Concurrent Downloads */}
          <div className="p-5 flex flex-wrap items-center justify-between gap-4">
            <div className="max-w-lg">
              <h2 className="text-sm font-medium text-slate-900 dark:text-slate-100">
                {t.setConcurrentLabel}
              </h2>
              <p className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                {t.setConcurrentHelp}
              </p>
            </div>
            <div className="flex items-center gap-3">
              <input
                type="range"
                min={1}
                max={8}
                value={draft.max_concurrent}
                onChange={(e) =>
                  setDraft((prev) => ({ ...prev, max_concurrent: Number(e.target.value) }))
                }
                className="w-32 accent-sky-600 cursor-pointer"
              />
              <input
                type="number"
                min={1}
                max={8}
                value={draft.max_concurrent}
                onChange={(e) =>
                  setDraft((prev) => ({
                    ...prev,
                    max_concurrent: Number(e.target.value) || 1,
                  }))
                }
                className="w-16 h-8 px-2 rounded-lg text-center text-xs font-mono tabular-nums bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
              />
            </div>
          </div>

          {/* Max Retries */}
          <div className="p-5 flex flex-wrap items-center justify-between gap-4">
            <div className="max-w-lg">
              <h2 className="text-sm font-medium text-slate-900 dark:text-slate-100">
                {t.setMaxRetriesLabel}
              </h2>
              <p className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                {t.setMaxRetriesDesc}
              </p>
            </div>
            <input
              type="number"
              min={0}
              max={20}
              value={draft.max_retries}
              onChange={(e) =>
                setDraft((prev) => ({
                  ...prev,
                  max_retries: Math.max(0, Number(e.target.value) || 0),
                }))
              }
              className="w-20 h-8 px-2 rounded-lg text-center text-xs font-mono tabular-nums bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
            />
          </div>

          {/* Auto Resume */}
          <label className="p-5 flex items-center justify-between gap-4 cursor-pointer">
            <div>
              <span className="text-sm font-medium text-slate-900 dark:text-slate-100 block">
                {t.setAutoResumeLabel}
              </span>
              <span className="text-xs text-slate-500 dark:text-slate-400 mt-0.5 block">
                {t.setAutoResumeDesc}
              </span>
            </div>
            <input
              type="checkbox"
              checked={draft.auto_resume}
              onChange={(e) => setDraft((prev) => ({ ...prev, auto_resume: e.target.checked }))}
              className="w-4 h-4 accent-sky-600 rounded cursor-pointer"
            />
          </label>

          {/* SHA-256 Verification */}
          <label className="p-5 flex items-center justify-between gap-4 cursor-pointer">
            <div>
              <span className="text-sm font-medium text-slate-900 dark:text-slate-100 block">
                {t.setVerifyShaLabel}
              </span>
              <span className="text-xs text-slate-500 dark:text-slate-400 mt-0.5 block">
                {t.setVerifyShaDesc}
              </span>
            </div>
            <input
              type="checkbox"
              checked={draft.verify_sha256}
              onChange={(e) => setDraft((prev) => ({ ...prev, verify_sha256: e.target.checked }))}
              className="w-4 h-4 accent-sky-600 rounded cursor-pointer"
            />
          </label>

          {/* Auto Directory Organization (<channel>/<YYYY-MM>/<filename>) */}
          <label className="p-5 flex items-center justify-between gap-4 cursor-pointer">
            <div>
              <span className="text-sm font-medium text-slate-900 dark:text-slate-100 block">
                {t.setOrganizeByChannelLabel}
              </span>
              <span className="text-xs text-slate-500 dark:text-slate-400 mt-0.5 block">
                {t.setOrganizeByChannelDesc}
              </span>
            </div>
            <input
              type="checkbox"
              checked={draft.organize_by_channel}
              onChange={(e) =>
                setDraft((prev) => ({ ...prev, organize_by_channel: e.target.checked }))
              }
              className="w-4 h-4 accent-sky-600 rounded cursor-pointer"
            />
          </label>

          {/* Photos & Albums toggles */}
          <label className="p-5 flex items-center justify-between gap-4 cursor-pointer">
            <div>
              <span className="text-sm font-medium text-slate-900 dark:text-slate-100 block">
                {t.setDownloadPhotosLabel}
              </span>
              <span className="text-xs text-slate-500 dark:text-slate-400 mt-0.5 block">
                {t.setDownloadPhotosDesc}
              </span>
            </div>
            <input
              type="checkbox"
              checked={draft.download_photos}
              onChange={(e) =>
                setDraft((prev) => ({ ...prev, download_photos: e.target.checked }))
              }
              className="w-4 h-4 accent-sky-600 rounded cursor-pointer"
            />
          </label>

          <label className="p-5 flex items-center justify-between gap-4 cursor-pointer">
            <div>
              <span className="text-sm font-medium text-slate-900 dark:text-slate-100 block">
                {t.setDownloadAlbumsLabel}
              </span>
              <span className="text-xs text-slate-500 dark:text-slate-400 mt-0.5 block">
                {t.setDownloadAlbumsDesc}
              </span>
            </div>
            <input
              type="checkbox"
              checked={draft.download_albums}
              onChange={(e) =>
                setDraft((prev) => ({ ...prev, download_albums: e.target.checked }))
              }
              className="w-4 h-4 accent-sky-600 rounded cursor-pointer"
            />
          </label>
        </div>
      )}

      {/* SECTION: PERFORMANCE (Chunk Size + Worker Mode + Live Allocation Preview) */}
      {section === "performance" && (
        <div className="space-y-5">
          {/* Chunk Size Configuration */}
          <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] p-5 space-y-4">
            <div>
              <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                {t.setChunkSizeLabel}
              </h2>
              <p className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                {t.setChunkSizeHelp}
              </p>
            </div>

            <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
              {CHUNK_SIZE_OPTIONS.map((opt) => {
                const selected = draft.chunk_size_bytes === opt.bytes;
                const title =
                  opt.key === "256k"
                    ? t.chunk256Title
                    : opt.key === "512k"
                      ? t.chunk512Title
                      : t.chunk1mTitle;
                const desc =
                  opt.key === "256k"
                    ? t.chunk256Desc
                    : opt.key === "512k"
                      ? t.chunk512Desc
                      : t.chunk1mDesc;
                return (
                  <button
                    key={opt.bytes}
                    type="button"
                    aria-pressed={selected}
                    onClick={() =>
                      setDraft((prev) => ({ ...prev, chunk_size_bytes: opt.bytes }))
                    }
                    className={`text-start rounded-xl border p-3.5 transition-all cursor-pointer ${
                      selected
                        ? "border-sky-500 bg-sky-500/8 dark:bg-sky-500/12 ring-1 ring-sky-500/40"
                        : "border-slate-200 dark:border-slate-800 bg-slate-50/50 dark:bg-[#0c1017] hover:border-slate-300 dark:hover:border-slate-700"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span
                        dir="auto"
                        className="text-sm font-semibold text-slate-900 dark:text-slate-100"
                      >
                        {title}
                      </span>
                      <span
                        dir="ltr"
                        className="text-[11px] font-mono tabular-nums text-slate-500 dark:text-slate-400"
                      >
                        {opt.exactBytesLabel}
                      </span>
                    </div>
                    <p className="mt-1.5 text-xs leading-relaxed text-slate-600 dark:text-slate-400">
                      {desc}
                    </p>
                  </button>
                );
              })}
            </div>

            <div className="rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/80 dark:border-slate-800 px-3.5 py-2.5 text-xs text-slate-600 dark:text-slate-400 flex items-start gap-2">
              <Info className="w-4 h-4 text-sky-500 shrink-0 mt-0.5" />
              <span>{t.setChunkSafeNote}</span>
            </div>
          </section>

          {/* Worker Budget & Mode */}
          <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] divide-y divide-slate-200/70 dark:divide-slate-800/70">
            {/* Global Worker Budget */}
            <div className="p-5 flex flex-wrap items-center justify-between gap-4">
              <div className="max-w-lg">
                <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                  {t.setGlobalWorkersLabel}
                </h2>
                <p className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                  {t.setGlobalWorkersHelp}
                </p>
              </div>
              <div className="flex items-center gap-3">
                <input
                  type="range"
                  min={1}
                  max={32}
                  value={draft.global_workers}
                  onChange={(e) =>
                    setDraft((prev) => ({
                      ...prev,
                      global_workers: Number(e.target.value),
                    }))
                  }
                  className="w-36 accent-sky-600 cursor-pointer"
                />
                <input
                  type="number"
                  min={1}
                  max={32}
                  value={draft.global_workers}
                  onChange={(e) =>
                    setDraft((prev) => ({
                      ...prev,
                      global_workers: Number(e.target.value) || 1,
                    }))
                  }
                  className="w-16 h-8 px-2 rounded-lg text-center text-xs font-mono tabular-nums bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                />
              </div>
            </div>

            {/* Worker Mode Selector */}
            <div className="p-5 space-y-3">
              <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                {t.setWorkerModeLabel}
              </h2>
              <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
                {(
                  [
                    ["adaptive", t.setWorkerModeAdaptive, t.setWorkerModeAdaptiveDesc],
                    ["fixed", t.setWorkerModeFixed, t.setWorkerModeFixedDesc],
                  ] as const
                ).map(([mode, title, desc]) => {
                  const selected = draft.worker_mode === mode;
                  return (
                    <button
                      key={mode}
                      type="button"
                      aria-pressed={selected}
                      onClick={() => setDraft((prev) => ({ ...prev, worker_mode: mode }))}
                      className={`text-start rounded-xl border p-3.5 transition-all cursor-pointer ${
                        selected
                          ? "border-sky-500 bg-sky-500/8 dark:bg-sky-500/12 ring-1 ring-sky-500/40"
                          : "border-slate-200 dark:border-slate-800 bg-slate-50/50 dark:bg-[#0c1017]"
                      }`}
                    >
                      <div className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                        {title}
                      </div>
                      <p className="mt-1 text-xs leading-relaxed text-slate-600 dark:text-slate-400">
                        {desc}
                      </p>
                    </button>
                  );
                })}
              </div>

              {/* Mode-Specific Controls */}
              {draft.worker_mode === "fixed" ? (
                <div className="pt-2 flex flex-wrap items-center justify-between gap-3">
                  <span className="text-xs font-medium text-slate-700 dark:text-slate-300">
                    {t.setFixedWorkersLabel}
                  </span>
                  <div className="flex items-center gap-3">
                    <input
                      type="range"
                      min={1}
                      max={32}
                      value={draft.fixed_workers}
                      onChange={(e) =>
                        setDraft((prev) => ({
                          ...prev,
                          fixed_workers: Number(e.target.value),
                        }))
                      }
                      className="w-36 accent-sky-600 cursor-pointer"
                    />
                    <input
                      type="number"
                      min={1}
                      max={32}
                      value={draft.fixed_workers}
                      onChange={(e) =>
                        setDraft((prev) => ({
                          ...prev,
                          fixed_workers: Number(e.target.value) || 1,
                        }))
                      }
                      className="w-16 h-8 px-2 rounded-lg text-center text-xs font-mono tabular-nums bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                    />
                  </div>
                </div>
              ) : (
                <div className="pt-2 grid grid-cols-1 sm:grid-cols-2 gap-4">
                  <label className="flex items-center justify-between gap-3 rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/80 dark:border-slate-800 px-3.5 py-2.5">
                    <span className="text-xs font-medium text-slate-700 dark:text-slate-300">
                      {t.setAdaptiveMinLabel}
                    </span>
                    <input
                      type="number"
                      min={1}
                      max={32}
                      value={draft.adaptive_min_workers}
                      onChange={(e) =>
                        setDraft((prev) => ({
                          ...prev,
                          adaptive_min_workers: Number(e.target.value) || 1,
                        }))
                      }
                      className="w-16 h-8 px-2 rounded-md text-center text-xs font-mono tabular-nums bg-white dark:bg-[#131924] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                    />
                  </label>
                  <label className="flex items-center justify-between gap-3 rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/80 dark:border-slate-800 px-3.5 py-2.5">
                    <span className="text-xs font-medium text-slate-700 dark:text-slate-300">
                      {t.setAdaptiveMaxLabel}
                    </span>
                    <input
                      type="number"
                      min={1}
                      max={32}
                      value={draft.adaptive_max_workers}
                      onChange={(e) =>
                        setDraft((prev) => ({
                          ...prev,
                          adaptive_max_workers: Number(e.target.value) || 1,
                        }))
                      }
                      className="w-16 h-8 px-2 rounded-md text-center text-xs font-mono tabular-nums bg-white dark:bg-[#131924] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                    />
                  </label>
                </div>
              )}
            </div>

            {/* Live Effective Allocation Preview */}
            <div className="p-5 space-y-3 bg-slate-50/60 dark:bg-[#0f141d]/60">
              <div>
                <h3 className="text-xs font-semibold text-slate-800 dark:text-slate-200">
                  {t.setAllocationPreviewTitle}
                </h3>
                <p className="text-[11px] text-slate-500 dark:text-slate-400 mt-0.5">
                  {t.setAllocationPreviewDesc}
                </p>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3 text-xs tabular-nums">
                {[
                  { label: t.alloc1File, list: alloc1 },
                  { label: t.alloc2Files, list: alloc2 },
                  { label: t.alloc3Files, list: alloc3 },
                ].map((row) => (
                  <div
                    key={row.label}
                    className="rounded-lg border border-slate-200 dark:border-slate-800 bg-white dark:bg-[#131924] px-3.5 py-2.5 flex items-center justify-between"
                  >
                    <span className="text-slate-600 dark:text-slate-400">{row.label}</span>
                    <span
                      dir="ltr"
                      className="font-mono font-semibold text-sky-600 dark:text-sky-400"
                    >
                      {row.list.join(" / ")} ({row.list.reduce((a, b) => a + b, 0)})
                    </span>
                  </div>
                ))}
              </div>
            </div>
          </section>

          {/* Concept Clarification Guide */}
          <section className="rounded-xl border border-slate-200/80 dark:border-slate-800/80 bg-slate-50/70 dark:bg-[#0f141d] p-4 space-y-1.5 text-xs text-slate-600 dark:text-slate-400">
            <h3 className="font-semibold text-slate-800 dark:text-slate-200 flex items-center gap-1.5">
              <Info className="w-3.5 h-3.5 text-sky-500" />
              {t.setConceptGuideTitle}
            </h3>
            <p>{t.setConceptConcurrent}</p>
            <p>{t.setConceptWorkers}</p>
            <p>{t.setConceptChunk}</p>
          </section>
        </div>
      )}

      {/* SECTION: ADVANCED */}
      {section === "advanced" && (
        <div className="space-y-5">
          <div className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] divide-y divide-slate-200/70 dark:divide-slate-800/70">
            <div className="p-5 flex flex-wrap items-center justify-between gap-4">
              <div>
                <h2 className="text-sm font-medium text-slate-900 dark:text-slate-100">
                  {t.setLogLevelLabel}
                </h2>
                <p className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                  {t.setLogLevelDesc}
                </p>
              </div>
              <select
                value={draft.log_level}
                onChange={(e) =>
                  setDraft((prev) => ({ ...prev, log_level: e.target.value as LogLevel }))
                }
                className="h-9 px-3 rounded-lg text-xs font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
              >
                <option value="error">ERROR</option>
                <option value="warn">WARN</option>
                <option value="info">INFO</option>
                <option value="debug">DEBUG</option>
              </select>
            </div>

            <label className="p-5 flex items-center justify-between gap-4 cursor-pointer">
              <div>
                <span className="text-sm font-medium text-slate-900 dark:text-slate-100 block">
                  {t.setPerfMonitoringLabel}
                </span>
                <span className="text-xs text-slate-500 dark:text-slate-400 mt-0.5 block">
                  {t.setPerfMonitoringDesc}
                </span>
              </div>
              <input
                type="checkbox"
                checked={draft.perf_monitoring}
                onChange={(e) =>
                  setDraft((prev) => ({ ...prev, perf_monitoring: e.target.checked }))
                }
                className="w-4 h-4 accent-sky-600 rounded cursor-pointer"
              />
            </label>
          </div>

          {/* V12 Persistent Session Vault & Data Storage Card */}
          <section className="rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] divide-y divide-slate-200/70 dark:divide-slate-800/70">
            <div className="p-5 space-y-3">
              <div className="flex items-start gap-2.5">
                <ShieldCheck className="w-4 h-4 text-emerald-500 mt-0.5 shrink-0" />
                <div>
                  <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                    {t.authVaultStatusTitle}
                  </h2>
                  <p className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                    {t.authVaultStatusSubtitle}
                  </p>
                </div>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs pt-1">
                <div className="rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/80 dark:border-slate-800 px-3.5 py-2.5">
                  <div className="text-[11px] text-slate-500 dark:text-slate-400">
                    {t.authVaultStorageDir}
                  </div>
                  <div
                    dir="ltr"
                    className="mt-1 font-mono text-[11px] text-slate-800 dark:text-slate-200 truncate"
                    title={sessionDiagnostics?.app_data_dir ?? "%APPDATA%\\com.telegramturbo.downloadmanager"}
                  >
                    {sessionDiagnostics?.app_data_dir ?? "%APPDATA%\\com.telegramturbo.downloadmanager"}
                  </div>
                </div>

                <div className="rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/80 dark:border-slate-800 px-3.5 py-2.5 flex items-center justify-between gap-2">
                  <span className="text-[11px] text-slate-500 dark:text-slate-400">
                    {t.authVaultSchemaVersion}
                  </span>
                  <span dir="ltr" className="font-mono font-semibold text-slate-800 dark:text-slate-200">
                    v{sessionDiagnostics?.schema_version ?? 3} (WAL)
                  </span>
                </div>

                <div className="rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/80 dark:border-slate-800 px-3.5 py-2.5 flex items-center justify-between gap-2">
                  <span className="text-[11px] text-slate-500 dark:text-slate-400">
                    {t.authVaultDpapiMode}
                  </span>
                  <span className="font-medium text-emerald-600 dark:text-emerald-400">
                    {sessionDiagnostics?.vault.vault_status.dpapi_protected ?? true
                      ? t.authVaultDpapiWindows
                      : t.authVaultDpapiFallback}
                  </span>
                </div>

                <div className="rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/80 dark:border-slate-800 px-3.5 py-2.5 flex items-center justify-between gap-2">
                  <span className="text-[11px] text-slate-500 dark:text-slate-400">
                    {t.authVaultEnvelope}
                  </span>
                  <span dir="ltr" className="font-mono text-slate-800 dark:text-slate-200">
                    {sessionDiagnostics?.vault.vault_status.envelope_version
                      ? `V12 Envelope v${sessionDiagnostics.vault.vault_status.envelope_version}`
                      : sessionDiagnostics?.vault.vault_status.legacy_v11_format
                        ? "V11 Legacy"
                        : "Ready"}
                  </span>
                </div>
              </div>

              {(sessionDiagnostics?.vault.vault_status.backup_exists ||
                sessionDiagnostics?.vault.vault_status.v11_backup_exists) && (
                <div className="text-[11px] text-slate-500 dark:text-slate-400 flex flex-wrap items-center gap-x-3 gap-y-1">
                  {sessionDiagnostics.vault.vault_status.backup_exists && (
                    <span>· {t.authVaultBackupPresent}</span>
                  )}
                  {sessionDiagnostics.vault.vault_status.v11_backup_exists && (
                    <span>· {t.authVaultV11BackupPresent}</span>
                  )}
                </div>
              )}
            </div>

            {/* Explicit Opt-In Delete All User Data */}
            <div className="p-5 flex flex-wrap items-center justify-between gap-4">
              <div className="max-w-lg">
                <h3 className="text-sm font-medium text-rose-700 dark:text-rose-400">
                  {t.authDeleteAllBtn}
                </h3>
                <p className="text-xs text-slate-500 dark:text-slate-400 mt-0.5">
                  {t.authDeleteAllDesc}
                </p>
              </div>
              <ActionButton
                variant="danger"
                size="sm"
                icon={<Trash2 className="w-3.5 h-3.5" />}
                onClick={() => setConfirmDeleteAll(true)}
              >
                {t.authDeleteAllBtn}
              </ActionButton>
            </div>
          </section>
        </div>
      )}

      <ConfirmDialog
        open={confirmDeleteAll}
        title={t.authDeleteAllConfirmTitle}
        body={t.authDeleteAllConfirmBody}
        confirmLabel={t.authDeleteAllBtn}
        cancelLabel={t.btnCancelAction}
        danger
        busy={deletingAll}
        onConfirm={handleDeleteAllData}
        onClose={() => setConfirmDeleteAll(false)}
      />
    </div>
  );
}
