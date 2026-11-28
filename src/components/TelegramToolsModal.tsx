import React, { useEffect, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  FileJson,
  Forward,
  FolderOpen,
  Upload,
  Users,
  X,
} from "lucide-react";
import { useApp } from "../app/ctx";
import { fmtBytes } from "../app/format";
import {
  tauriApi,
  type ChatSummary,
  type ExportChatResult,
  type ExportMembersResult,
  type ForwardResult,
  type UploadResult,
} from "../app/tauriBridge";
import { ActionButton } from "./ActionButton";

export type ToolsTab = "export_chat" | "export_members" | "upload" | "forward";

interface TelegramToolsModalProps {
  open: boolean;
  initialTab?: ToolsTab;
  chat: ChatSummary;
  initialForwardIds?: number[];
  onClose: () => void;
}

export function TelegramToolsModal({
  open,
  initialTab = "export_chat",
  chat,
  initialForwardIds = [],
  onClose,
}: TelegramToolsModalProps) {
  const { t, chats, snap, notify, isTauri } = useApp();
  const [tab, setTab] = useState<ToolsTab>(initialTab);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Export Messages state
  const [minId, setMinId] = useState("");
  const [maxId, setMaxId] = useState("");
  const [query, setQuery] = useState("");
  const [excludeExt, setExcludeExt] = useState("");
  const [maxMessages, setMaxMessages] = useState("500");
  const [selectedMediaTypes, setSelectedMediaTypes] = useState<string[]>([]);
  const [exportResult, setExportResult] = useState<ExportChatResult | null>(null);

  // Export Members state
  const [membersLimit, setMembersLimit] = useState("500");
  const [membersResult, setMembersResult] = useState<ExportMembersResult | null>(null);

  // Upload state
  const [uploadPaths, setUploadPaths] = useState<string[]>([]);
  const [uploadCaption, setUploadCaption] = useState("");
  const [uploadAsAlbum, setUploadAsAlbum] = useState(false);
  const [uploadResult, setUploadResult] = useState<UploadResult | null>(null);

  // Forward / Clone state
  const [destChatId, setDestChatId] = useState<string>(String(chat.id));
  const [forwardIdsText, setForwardIdsText] = useState("");
  const [dropAuthor, setDropAuthor] = useState(true);
  const [forwardResult, setForwardResult] = useState<ForwardResult | null>(null);

  useEffect(() => {
    if (!open) return;
    setTab(initialTab);
    setError(null);
    if (initialForwardIds.length > 0) {
      setForwardIdsText(initialForwardIds.join(", "));
    }
    if (!destChatId || destChatId === "0") {
      setDestChatId(String(chat.id));
    }
  }, [open, initialTab, initialForwardIds, chat.id, destChatId]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !busy) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, busy, onClose]);

  if (!open) return null;

  const toggleMediaType = (kind: string) => {
    setSelectedMediaTypes((prev) =>
      prev.includes(kind) ? prev.filter((k) => k !== kind) : [...prev, kind]
    );
  };

  const runExportChat = async (dryRun: boolean) => {
    setError(null);
    if (!isTauri) {
      setError(t.runtimeDisconnectedBanner);
      return;
    }
    setBusy(true);
    try {
      const parsedMin = minId.trim() ? Number(minId.trim()) : null;
      const parsedMax = maxId.trim() ? Number(maxId.trim()) : null;
      const parsedLimit = maxMessages.trim() ? Number(maxMessages.trim()) : 500;
      const excludeList = excludeExt
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      const res = await tauriApi.exportChatJson(chat.id, {
        min_id: parsedMin && Number.isInteger(parsedMin) ? parsedMin : null,
        max_id: parsedMax && Number.isInteger(parsedMax) ? parsedMax : null,
        media_types: selectedMediaTypes,
        query: query.trim() || null,
        exclude_extensions: excludeList,
        max_messages: parsedLimit && parsedLimit > 0 ? parsedLimit : 500,
        dry_run: dryRun,
      });
      setExportResult(res);
      if (!dryRun && res.output_path) {
        notify("success", `${t.toolsExportSavedTo} ${res.output_path}`);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const runExportMembers = async (dryRun: boolean) => {
    setError(null);
    if (!isTauri) {
      setError(t.runtimeDisconnectedBanner);
      return;
    }
    setBusy(true);
    try {
      const limit = Math.max(1, Number(membersLimit.trim()) || 500);
      const res = await tauriApi.exportMembersJson(chat.id, limit, dryRun);
      setMembersResult(res);
      if (!dryRun && res.output_path) {
        notify("success", `${t.toolsExportSavedTo} ${res.output_path}`);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handlePickFiles = async () => {
    setError(null);
    if (!isTauri) {
      setError(t.runtimeDisconnectedBanner);
      return;
    }
    try {
      const picked = await tauriApi.pickFiles();
      if (picked.length > 0) {
        setUploadPaths(picked);
        if (picked.length > 1) setUploadAsAlbum(true);
      }
    } catch (e) {
      setError(String(e));
    }
  };

  const runUpload = async () => {
    setError(null);
    if (!isTauri) {
      setError(t.runtimeDisconnectedBanner);
      return;
    }
    if (uploadPaths.length === 0) return;
    setBusy(true);
    try {
      const res = await tauriApi.uploadFiles(
        chat.id,
        uploadPaths,
        uploadCaption.trim(),
        uploadAsAlbum
      );
      setUploadResult(res);
      notify("success", t.toolsUploadDone);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const runForward = async (dryRun: boolean) => {
    setError(null);
    if (!isTauri) {
      setError(t.runtimeDisconnectedBanner);
      return;
    }
    const ids = forwardIdsText
      .split(/[\s,]+/)
      .map((s) => Number(s.trim()))
      .filter((n) => Number.isInteger(n) && n > 0);
    if (ids.length === 0) {
      setError(t.toolsForwardIds);
      return;
    }
    const targetId = Number(destChatId);
    if (!Number.isFinite(targetId)) return;

    setBusy(true);
    try {
      const res = await tauriApi.forwardMessages(
        chat.id,
        targetId,
        ids,
        dropAuthor,
        dryRun
      );
      setForwardResult(res);
      if (!dryRun) {
        notify("success", res.preview_summary);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const uploadProg = snap?.upload_progress;
  const uploadPct =
    uploadProg && uploadProg.total_bytes > 0
      ? Math.min(100, Math.round((uploadProg.done_bytes / uploadProg.total_bytes) * 100))
      : 0;

  const tabs: { key: ToolsTab; label: string; icon: React.ReactNode }[] = [
    { key: "export_chat", label: t.toolsTabExportChat, icon: <FileJson className="w-3.5 h-3.5" /> },
    { key: "export_members", label: t.toolsTabExportMembers, icon: <Users className="w-3.5 h-3.5" /> },
    { key: "upload", label: t.toolsTabUpload, icon: <Upload className="w-3.5 h-3.5" /> },
    { key: "forward", label: t.toolsTabForward, icon: <Forward className="w-3.5 h-3.5" /> },
  ];

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="tools-modal-title"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/65 backdrop-blur-[2px] p-4"
      onClick={(e) => {
        if (e.target === e.currentTarget && !busy) onClose();
      }}
    >
      <div className="w-full max-w-2xl rounded-xl border border-slate-200 dark:border-slate-800 bg-white dark:bg-[#131924] shadow-2xl overflow-hidden flex flex-col max-h-[88vh]">
        {/* Header */}
        <div className="px-5 py-4 border-b border-slate-200/80 dark:border-slate-800/80 flex items-center justify-between gap-3">
          <div className="min-w-0">
            <h2
              id="tools-modal-title"
              className="text-sm font-semibold text-slate-900 dark:text-slate-100 truncate"
            >
              {t.toolsModalTitle}
            </h2>
            <p dir="auto" className="text-xs text-slate-500 dark:text-slate-400 truncate mt-0.5">
              {chat.title}
              {chat.username ? ` (@${chat.username})` : ""}
            </p>
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={onClose}
            aria-label={t.btnClose}
            className="p-1.5 rounded-md text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 hover:bg-slate-100 dark:hover:bg-slate-800 cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Tool Tabs */}
        <div className="px-5 py-2.5 border-b border-slate-200/70 dark:border-slate-800/70 flex items-center gap-1 overflow-x-auto bg-slate-50/70 dark:bg-[#0f141d]">
          {tabs.map((item) => (
            <button
              key={item.key}
              type="button"
              onClick={() => {
                setTab(item.key);
                setError(null);
              }}
              className={`h-8 px-3 rounded-lg text-xs font-medium whitespace-nowrap shrink-0 flex items-center gap-1.5 transition-colors cursor-pointer ${
                tab === item.key
                  ? "bg-sky-600 text-white dark:bg-sky-500 dark:text-slate-950"
                  : "text-slate-600 dark:text-slate-400 hover:bg-slate-200/60 dark:hover:bg-slate-800"
              }`}
            >
              {item.icon}
              <span>{item.label}</span>
            </button>
          ))}
        </div>

        {/* Body */}
        <div className="p-5 overflow-y-auto space-y-4 text-xs">
          {error && (
            <div
              role="alert"
              className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 text-rose-700 dark:text-rose-300 flex items-start gap-2"
            >
              <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
              <span className="break-words">{error}</span>
            </div>
          )}

          {/* TAB 1: EXPORT CHAT JSON */}
          {tab === "export_chat" && (
            <div className="space-y-4">
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                <label className="block space-y-1">
                  <span className="font-medium text-slate-700 dark:text-slate-300">
                    {t.toolsMinId}
                  </span>
                  <input
                    type="number"
                    dir="ltr"
                    value={minId}
                    onChange={(e) => setMinId(e.target.value)}
                    placeholder="1"
                    className="w-full h-8 px-2.5 rounded-lg font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                  />
                </label>
                <label className="block space-y-1">
                  <span className="font-medium text-slate-700 dark:text-slate-300">
                    {t.toolsMaxId}
                  </span>
                  <input
                    type="number"
                    dir="ltr"
                    value={maxId}
                    onChange={(e) => setMaxId(e.target.value)}
                    placeholder="99999"
                    className="w-full h-8 px-2.5 rounded-lg font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                  />
                </label>
                <label className="block space-y-1">
                  <span className="font-medium text-slate-700 dark:text-slate-300">
                    {t.toolsMaxMessages}
                  </span>
                  <input
                    type="number"
                    dir="ltr"
                    value={maxMessages}
                    onChange={(e) => setMaxMessages(e.target.value)}
                    className="w-full h-8 px-2.5 rounded-lg font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                  />
                </label>
              </div>

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <label className="block space-y-1">
                  <span className="font-medium text-slate-700 dark:text-slate-300">
                    {t.toolsQueryFilter}
                  </span>
                  <input
                    type="text"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    className="w-full h-8 px-2.5 rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                  />
                </label>
                <label className="block space-y-1">
                  <span className="font-medium text-slate-700 dark:text-slate-300">
                    {t.toolsExcludeExt}
                  </span>
                  <input
                    type="text"
                    dir="ltr"
                    value={excludeExt}
                    onChange={(e) => setExcludeExt(e.target.value)}
                    placeholder="tmp, exe"
                    className="w-full h-8 px-2.5 rounded-lg font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                  />
                </label>
              </div>

              <div className="flex flex-wrap items-center gap-1.5">
                {["video", "photo", "document", "archive", "audio", "text"].map((kind) => {
                  const active = selectedMediaTypes.includes(kind);
                  return (
                    <button
                      key={kind}
                      type="button"
                      onClick={() => toggleMediaType(kind)}
                      className={`h-7 px-2.5 rounded-md border text-[11px] font-medium transition-colors cursor-pointer ${
                        active
                          ? "bg-sky-600 text-white border-sky-500 dark:bg-sky-500 dark:text-slate-950"
                          : "bg-slate-50 dark:bg-[#0c1017] text-slate-600 dark:text-slate-400 border-slate-200 dark:border-slate-700"
                      }`}
                    >
                      {kind}
                    </button>
                  );
                })}
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <ActionButton
                  variant="secondary"
                  size="sm"
                  visualState={busy ? "loading" : "idle"}
                  onClick={() => runExportChat(true)}
                >
                  {t.toolsBtnDryRun}
                </ActionButton>
                <ActionButton
                  variant="primary"
                  size="sm"
                  visualState={busy ? "loading" : "idle"}
                  icon={<FileJson className="w-3.5 h-3.5" />}
                  onClick={() => runExportChat(false)}
                >
                  {t.toolsBtnExportJson}
                </ActionButton>
              </div>

              {exportResult && (
                <div className="rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-[#0c1017] p-3.5 space-y-1.5">
                  <div className="flex items-center gap-2 font-medium text-emerald-600 dark:text-emerald-400">
                    <CheckCircle2 className="w-4 h-4 shrink-0" />
                    <span>
                      {exportResult.dry_run
                        ? t.toolsDryRunResult
                        : `${t.toolsExportSavedTo} ${exportResult.output_path ?? ""}`}
                    </span>
                  </div>
                  <div className="text-slate-600 dark:text-slate-400 font-mono tabular-nums">
                    matched={exportResult.matched_messages} / scanned=
                    {exportResult.scanned_messages} · media_size=
                    {fmtBytes(exportResult.total_media_bytes)}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* TAB 2: EXPORT MEMBERS JSON */}
          {tab === "export_members" && (
            <div className="space-y-4">
              <p className="text-slate-500 dark:text-slate-400 leading-relaxed">
                {t.toolsMembersNote}
              </p>
              <label className="block max-w-xs space-y-1">
                <span className="font-medium text-slate-700 dark:text-slate-300">
                  {t.toolsMembersLimit}
                </span>
                <input
                  type="number"
                  dir="ltr"
                  value={membersLimit}
                  onChange={(e) => setMembersLimit(e.target.value)}
                  className="w-full h-8 px-2.5 rounded-lg font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                />
              </label>

              <div className="flex flex-wrap items-center gap-2">
                <ActionButton
                  variant="secondary"
                  size="sm"
                  visualState={busy ? "loading" : "idle"}
                  onClick={() => runExportMembers(true)}
                >
                  {t.toolsBtnDryRun}
                </ActionButton>
                <ActionButton
                  variant="primary"
                  size="sm"
                  visualState={busy ? "loading" : "idle"}
                  icon={<Users className="w-3.5 h-3.5" />}
                  onClick={() => runExportMembers(false)}
                >
                  {t.toolsBtnExportJson}
                </ActionButton>
              </div>

              {membersResult && (
                <div className="rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-[#0c1017] p-3.5 space-y-1.5">
                  <div className="flex items-center gap-2 font-medium text-emerald-600 dark:text-emerald-400">
                    <CheckCircle2 className="w-4 h-4 shrink-0" />
                    <span>
                      {membersResult.dry_run
                        ? t.toolsDryRunResult
                        : `${t.toolsExportSavedTo} ${membersResult.output_path ?? ""}`}
                    </span>
                  </div>
                  <div className="font-mono tabular-nums text-slate-600 dark:text-slate-400">
                    total_members={membersResult.total_members}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* TAB 3: UPLOAD FILES / ALBUM */}
          {tab === "upload" && (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center gap-2">
                <ActionButton
                  variant="secondary"
                  size="sm"
                  icon={<FolderOpen className="w-3.5 h-3.5" />}
                  onClick={handlePickFiles}
                >
                  {t.toolsPickFiles}
                </ActionButton>
                {uploadPaths.length > 0 && (
                  <span className="text-slate-500 dark:text-slate-400 tabular-nums">
                    {t.toolsSelectedFiles}: {uploadPaths.length}
                  </span>
                )}
              </div>

              {uploadPaths.length > 0 && (
                <div className="rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-[#0c1017] p-2.5 max-h-28 overflow-y-auto space-y-1 font-mono text-[11px] text-slate-600 dark:text-slate-300">
                  {uploadPaths.map((p) => (
                    <div key={p} dir="ltr" className="truncate">
                      {p}
                    </div>
                  ))}
                </div>
              )}

              <label className="block space-y-1">
                <span className="font-medium text-slate-700 dark:text-slate-300">
                  {t.toolsUploadCaption}
                </span>
                <input
                  type="text"
                  value={uploadCaption}
                  onChange={(e) => setUploadCaption(e.target.value)}
                  className="w-full h-8 px-2.5 rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                />
              </label>

              <label className="flex items-center gap-2 text-slate-700 dark:text-slate-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={uploadAsAlbum}
                  onChange={(e) => setUploadAsAlbum(e.target.checked)}
                  className="w-4 h-4 accent-sky-600 rounded cursor-pointer"
                />
                <span>{t.toolsUploadAsAlbum}</span>
              </label>

              {uploadProg && (
                <div className="space-y-1.5 rounded-lg border border-sky-500/30 bg-sky-500/8 p-3">
                  <div className="flex items-center justify-between gap-2 text-[11px]">
                    <span className="truncate font-medium text-slate-800 dark:text-slate-200">
                      {uploadProg.current_file} ({uploadProg.file_index}/{uploadProg.total_files})
                    </span>
                    <span dir="ltr" className="font-mono tabular-nums text-sky-600 dark:text-sky-400">
                      {uploadPct}% ({fmtBytes(uploadProg.done_bytes)} /{" "}
                      {fmtBytes(uploadProg.total_bytes)})
                    </span>
                  </div>
                  <div className="h-1.5 rounded-full bg-slate-200 dark:bg-slate-800 overflow-hidden">
                    <div
                      className="h-full bg-sky-500 transition-all"
                      style={{ width: `${uploadPct}%` }}
                    />
                  </div>
                </div>
              )}

              <ActionButton
                variant="primary"
                size="sm"
                visualState={busy ? "loading" : "idle"}
                loadingLabel={t.toolsUploading}
                disabled={uploadPaths.length === 0}
                icon={<Upload className="w-3.5 h-3.5" />}
                onClick={runUpload}
              >
                {t.toolsBtnUpload}
              </ActionButton>

              {uploadResult && (
                <div className="rounded-lg border border-emerald-500/30 bg-emerald-500/10 p-3 text-emerald-700 dark:text-emerald-300 flex items-center gap-2">
                  <CheckCircle2 className="w-4 h-4 shrink-0" />
                  <span>
                    {t.toolsUploadDone} ({uploadResult.uploaded_files} {t.filesUnit} ·{" "}
                    {fmtBytes(uploadResult.total_bytes)})
                  </span>
                </div>
              )}
            </div>
          )}

          {/* TAB 4: FORWARD / CLONE */}
          {tab === "forward" && (
            <div className="space-y-4">
              <label className="block space-y-1">
                <span className="font-medium text-slate-700 dark:text-slate-300">
                  {t.toolsForwardDest}
                </span>
                <select
                  value={destChatId}
                  onChange={(e) => setDestChatId(e.target.value)}
                  className="w-full h-9 px-2.5 rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                >
                  {chats.map((c) => (
                    <option key={c.id} value={String(c.id)}>
                      {c.title}
                      {c.username ? ` (@${c.username})` : ""}
                    </option>
                  ))}
                </select>
              </label>

              <label className="block space-y-1">
                <span className="font-medium text-slate-700 dark:text-slate-300">
                  {t.toolsForwardIds}
                </span>
                <input
                  type="text"
                  dir="ltr"
                  value={forwardIdsText}
                  onChange={(e) => setForwardIdsText(e.target.value)}
                  placeholder="101, 102, 103"
                  className="w-full h-8 px-2.5 rounded-lg font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700 text-slate-900 dark:text-slate-100"
                />
              </label>

              <label className="flex items-center gap-2 text-slate-700 dark:text-slate-300 cursor-pointer">
                <input
                  type="checkbox"
                  checked={dropAuthor}
                  onChange={(e) => setDropAuthor(e.target.checked)}
                  className="w-4 h-4 accent-sky-600 rounded cursor-pointer"
                />
                <span>{t.toolsForwardDropAuthor}</span>
              </label>

              <div className="flex flex-wrap items-center gap-2">
                <ActionButton
                  variant="secondary"
                  size="sm"
                  visualState={busy ? "loading" : "idle"}
                  onClick={() => runForward(true)}
                >
                  {t.toolsBtnDryRun}
                </ActionButton>
                <ActionButton
                  variant="primary"
                  size="sm"
                  visualState={busy ? "loading" : "idle"}
                  icon={<Forward className="w-3.5 h-3.5" />}
                  onClick={() => runForward(false)}
                >
                  {t.toolsBtnForward}
                </ActionButton>
              </div>

              {forwardResult && (
                <div className="rounded-lg border border-slate-200 dark:border-slate-800 bg-slate-50 dark:bg-[#0c1017] p-3.5 space-y-1">
                  <div className="flex items-center gap-2 font-medium text-emerald-600 dark:text-emerald-400">
                    <CheckCircle2 className="w-4 h-4 shrink-0" />
                    <span>
                      {forwardResult.dry_run ? t.toolsDryRunResult : forwardResult.preview_summary}
                    </span>
                  </div>
                  {forwardResult.dry_run && (
                    <div className="text-slate-600 dark:text-slate-400">
                      {forwardResult.preview_summary}
                    </div>
                  )}
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
