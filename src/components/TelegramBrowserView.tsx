import React, { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  Archive,
  Check,
  Download,
  FileText,
  Film,
  Hash,
  Image as ImageIcon,
  Info,
  KeyRound,
  Loader2,
  Lock,
  MessageSquare,
  Music,
  Package,
  Pause,
  Phone,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldCheck,
  Users,
} from "lucide-react";
import { useApp } from "../app/ctx";
import { fmtBytes, fmtCountdown, fmtDate } from "../app/format";
import {
  classifyFileType,
  getMediaDownloadState,
  parseFloodWaitError,
  type FileCategory,
} from "../app/settingsLogic";
import { tauriApi, type MediaItem } from "../app/tauriBridge";
import { ActionButton } from "./ActionButton";

function useCountdownSeconds(untilMs: number | null): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!untilMs || untilMs <= Date.now()) return;
    const id = window.setInterval(() => setNow(Date.now()), 500);
    return () => window.clearInterval(id);
  }, [untilMs]);
  if (!untilMs || untilMs <= now) return 0;
  return Math.ceil((untilMs - now) / 1000);
}

function fileCategoryIcon(cat: FileCategory) {
  switch (cat) {
    case "video":
      return <Film className="w-4 h-4 text-sky-500" />;
    case "audio":
      return <Music className="w-4 h-4 text-violet-500" />;
    case "archive":
      return <Archive className="w-4 h-4 text-amber-500" />;
    case "image":
      return <ImageIcon className="w-4 h-4 text-emerald-500" />;
    case "software":
      return <Package className="w-4 h-4 text-rose-500" />;
    default:
      return <FileText className="w-4 h-4 text-slate-400" />;
  }
}

function TelegramAuthPanel() {
  const { auth, setAuth, t, isTauri, notify } = useApp();
  const [apiId, setApiId] = useState("");
  const [apiHash, setApiHash] = useState("");
  const [phone, setPhone] = useState("");
  const [code, setCode] = useState("");
  const [password, setPassword] = useState("");
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const runAuth = async (action: string, fn: () => Promise<void>) => {
    setError(null);
    if (!isTauri) {
      setError(t.runtimeDisconnectedBanner);
      return;
    }
    setBusyAction(action);
    try {
      await fn();
    } catch (e) {
      const msg = String(e);
      setError(msg);
      notify("error", msg);
    } finally {
      setBusyAction(null);
    }
  };

  const handleRestore = () =>
    runAuth("restore", async () => {
      const parsedId = Number(apiId.trim());
      if (!Number.isInteger(parsedId) || parsedId <= 0 || !apiHash.trim()) {
        throw new Error(t.authMissingFields);
      }
      const st = await tauriApi.authRestore(parsedId, apiHash.trim());
      setAuth(st);
      if (st.step === "ready") {
        notify("success", t.authSessionRestored);
      } else {
        setError(t.authNoSavedSession);
      }
    });

  const handleRequestCode = () =>
    runAuth("request", async () => {
      const parsedId = Number(apiId.trim());
      if (!Number.isInteger(parsedId) || parsedId <= 0 || !apiHash.trim()) {
        throw new Error(t.authMissingFields);
      }
      if (!phone.trim()) {
        throw new Error(t.authMissingPhone);
      }
      const st = await tauriApi.authRequestCode(parsedId, apiHash.trim(), phone.trim());
      setAuth(st);
    });

  const handleVerifyCode = () =>
    runAuth("code", async () => {
      const st = await tauriApi.authVerifyCode(code.trim());
      setAuth(st);
      if (st.step === "ready") notify("success", t.authSignedIn);
    });

  const handleVerify2fa = () =>
    runAuth("2fa", async () => {
      const st = await tauriApi.authVerify2fa(password);
      setAuth(st);
      if (st.step === "ready") notify("success", t.authSignedIn);
    });

  return (
    <div className="max-w-lg mx-auto my-6 rounded-xl border border-slate-200 dark:border-slate-800 bg-white dark:bg-[#131924] p-6 space-y-5 shadow-xs">
      <div className="flex items-start gap-3">
        <div className="p-2.5 rounded-xl bg-sky-500/12 text-sky-600 dark:text-sky-400 shrink-0">
          <ShieldCheck className="w-5 h-5" />
        </div>
        <div>
          <h2 className="text-base font-semibold text-slate-900 dark:text-slate-100">
            {t.authConnectTitle}
          </h2>
          <p className="mt-1 text-xs leading-relaxed text-slate-500 dark:text-slate-400">
            {t.authConnectSubtitle}
          </p>
        </div>
      </div>

      {auth.step === "disconnected" && (
        <form
          className="space-y-4"
          onSubmit={(e) => {
            e.preventDefault();
            handleRequestCode();
          }}
        >
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
            <label className="block space-y-1.5">
              <span className="text-xs font-medium text-slate-700 dark:text-slate-300">
                {t.apiIdLabel}
              </span>
              <input
                type="text"
                inputMode="numeric"
                dir="ltr"
                value={apiId}
                onChange={(e) => setApiId(e.target.value)}
                placeholder="12345678"
                className="w-full h-9 px-3 rounded-lg text-sm font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700/90 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
              />
            </label>
            <label className="block space-y-1.5">
              <span className="text-xs font-medium text-slate-700 dark:text-slate-300">
                {t.apiHashLabel}
              </span>
              <input
                type="password"
                dir="ltr"
                value={apiHash}
                onChange={(e) => setApiHash(e.target.value)}
                placeholder="••••••••••••••••"
                className="w-full h-9 px-3 rounded-lg text-sm font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700/90 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
              />
            </label>
          </div>

          <label className="block space-y-1.5">
            <span className="text-xs font-medium text-slate-700 dark:text-slate-300 flex items-center gap-1.5">
              <Phone className="w-3.5 h-3.5 text-slate-400" />
              {t.phoneLabel}
            </span>
            <input
              type="tel"
              dir="ltr"
              value={phone}
              onChange={(e) => setPhone(e.target.value)}
              placeholder={t.phonePlaceholder}
              className="w-full h-9 px-3 rounded-lg text-sm font-mono bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700/90 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
            />
          </label>

          <p className="text-[11px] text-slate-500 dark:text-slate-400 flex items-center gap-1.5">
            <Info className="w-3.5 h-3.5 shrink-0 text-slate-400" />
            {t.authApiHelp}
          </p>

          <div className="flex flex-wrap items-center gap-2 pt-1">
            <ActionButton
              type="submit"
              variant="primary"
              size="md"
              visualState={busyAction === "request" ? "loading" : "idle"}
              disabled={busyAction !== null}
              icon={<KeyRound className="w-4 h-4" />}
              className="flex-1"
            >
              {t.btnSendCode}
            </ActionButton>
            <ActionButton
              variant="secondary"
              size="md"
              visualState={busyAction === "restore" ? "loading" : "idle"}
              disabled={busyAction !== null}
              onClick={handleRestore}
            >
              {t.btnRestoreSession}
            </ActionButton>
          </div>
        </form>
      )}

      {auth.step === "awaiting_code" && (
        <form
          className="space-y-4"
          onSubmit={(e) => {
            e.preventDefault();
            handleVerifyCode();
          }}
        >
          <p className="text-xs text-slate-600 dark:text-slate-400">
            {t.codeLabel}: <span className="font-mono font-medium">{auth.phone}</span>
          </p>
          <input
            type="text"
            inputMode="numeric"
            dir="ltr"
            value={code}
            onChange={(e) => setCode(e.target.value)}
            placeholder={t.codePlaceholder}
            className="w-full h-10 px-3 rounded-lg text-base font-mono tracking-widest bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700/90 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
          />
          <div className="flex items-center gap-2">
            <ActionButton
              type="submit"
              variant="primary"
              size="md"
              visualState={busyAction === "code" ? "loading" : "idle"}
              className="flex-1"
            >
              {t.btnVerifyCode}
            </ActionButton>
            <ActionButton
              variant="secondary"
              size="md"
              onClick={() => setAuth({ step: "disconnected" })}
            >
              {t.btnBackToPhone}
            </ActionButton>
          </div>
        </form>
      )}

      {auth.step === "awaiting_password" && (
        <form
          className="space-y-4"
          onSubmit={(e) => {
            e.preventDefault();
            handleVerify2fa();
          }}
        >
          {auth.hint && (
            <p className="text-xs text-slate-500 dark:text-slate-400">
              {t.passwordHint}: <span className="font-medium text-slate-700 dark:text-slate-200">{auth.hint}</span>
            </p>
          )}
          <label className="block space-y-1.5">
            <span className="text-xs font-medium text-slate-700 dark:text-slate-300 flex items-center gap-1.5">
              <Lock className="w-3.5 h-3.5 text-slate-400" />
              {t.passwordLabel}
            </span>
            <input
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              className="w-full h-10 px-3 rounded-lg text-sm bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700/90 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
            />
          </label>
          <ActionButton
            type="submit"
            variant="primary"
            size="md"
            visualState={busyAction === "2fa" ? "loading" : "idle"}
            className="w-full"
          >
            {t.btnVerify2fa}
          </ActionButton>
        </form>
      )}

      {error && (
        <div
          role="alert"
          className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-700 dark:text-rose-300 flex items-start gap-2"
        >
          <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
          <span className="break-words">{error}</span>
        </div>
      )}
    </div>
  );
}

export function TelegramBrowserView() {
  const {
    auth,
    snap,
    t,
    lang,
    chats,
    chatsFromCache,
    chatsLoadedOnce,
    chatsLoading,
    chatsError,
    dialogFloodUntil,
    mediaFloodUntil,
    selectedChatId,
    setSelectedChatId,
    mediaByChat,
    loadChats,
    loadChatMedia,
    mediaLoadingChatId,
    mediaErrorByChat,
    refreshSnapshot,
    notify,
    setActiveTab,
  } = useApp();

  const [chatQuery, setChatQuery] = useState("");
  const [mediaQuery, setMediaQuery] = useState("");
  const [mediaTypeFilter, setMediaTypeFilter] = useState<"all" | "video" | "archive" | "audio" | "document">("all");
  const [connectingKeys, setConnectingKeys] = useState<Set<string>>(() => new Set());
  const [loadingMore, setLoadingMore] = useState(false);

  const dialogFloodSecs = useCountdownSeconds(dialogFloodUntil);
  const mediaFloodSecs = useCountdownSeconds(mediaFloodUntil);

  // Initial dialog load ONLY once when authenticated and cache is empty
  useEffect(() => {
    if (auth.step === "ready" && !chatsLoadedOnce && !chatsLoading && dialogFloodSecs === 0) {
      loadChats(false);
    }
  }, [auth.step, chatsLoadedOnce, chatsLoading, dialogFloodSecs, loadChats]);

  const filteredChats = useMemo(() => {
    const q = chatQuery.trim().toLowerCase();
    if (!q) return chats;
    return chats.filter(
      (c) =>
        c.title.toLowerCase().includes(q) ||
        (c.username && c.username.toLowerCase().includes(q))
    );
  }, [chats, chatQuery]);

  const selectedChat = useMemo(
    () => chats.find((c) => c.id === selectedChatId) ?? null,
    [chats, selectedChatId]
  );

  const currentMediaState = selectedChatId != null ? mediaByChat[selectedChatId] : undefined;
  const currentMediaError = selectedChatId != null ? mediaErrorByChat[selectedChatId] : null;
  const isMediaLoading = selectedChatId != null && mediaLoadingChatId === selectedChatId && !loadingMore;

  const filteredMedia = useMemo(() => {
    const list = currentMediaState?.items ?? [];
    const q = mediaQuery.trim().toLowerCase();
    return list.filter((item) => {
      if (q && !item.filename.toLowerCase().includes(q)) return false;
      if (mediaTypeFilter !== "all") {
        const cat = classifyFileType(item.filename, item.mime_type);
        if (mediaTypeFilter === "document") {
          return cat === "document" || cat === "other" || cat === "software" || cat === "image";
        }
        return cat === mediaTypeFilter;
      }
      return true;
    });
  }, [currentMediaState, mediaQuery, mediaTypeFilter]);

  const handleSelectChat = (chatId: number) => {
    setSelectedChatId(chatId);
    setMediaQuery("");
    setMediaTypeFilter("all");
    if (!mediaByChat[chatId]?.loadedOnce) {
      loadChatMedia(chatId, false);
    }
  };

  const handleLoadMore = async () => {
    if (selectedChatId == null || loadingMore || mediaFloodSecs > 0) return;
    setLoadingMore(true);
    try {
      await loadChatMedia(selectedChatId, true);
    } finally {
      setLoadingMore(false);
    }
  };

  const handleDownloadClick = async (item: MediaItem) => {
    const key = `${item.chat_id}:${item.message_id}`;
    const state = getMediaDownloadState(snap?.jobs ?? [], item.chat_id, item.message_id, connectingKeys);

    // If paused or failed, resume existing task instead of duplicating
    if (state.kind === "paused" || state.kind === "failed") {
      try {
        await tauriApi.resume(state.jobId);
        await refreshSnapshot();
        notify("success", `${t.btnResume}: ${item.filename}`);
      } catch (e) {
        notify("error", String(e));
      }
      return;
    }

    // If downloading or queued, jump to Downloads view so user can manage it
    if (state.kind === "downloading" || state.kind === "queued" || state.kind === "completed") {
      setActiveTab("downloads");
      return;
    }

    if (connectingKeys.has(key)) return;
    setConnectingKeys((prev) => {
      const next = new Set(prev);
      next.add(key);
      return next;
    });
    try {
      await tauriApi.enqueue(item.chat_id, item.message_id);
      await refreshSnapshot();
      notify("success", `${t.dlBtnQueued}: ${item.filename}`);
    } catch (e) {
      notify("error", String(e));
    } finally {
      setConnectingKeys((prev) => {
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
    }
  };

  if (auth.step !== "ready") {
    return (
      <div className="space-y-4">
        <div>
          <h1 className="text-xl font-semibold tracking-tight text-slate-900 dark:text-slate-50">
            {t.chatsTitle}
          </h1>
          <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
            {t.chatsSubtitle}
          </p>
        </div>
        <TelegramAuthPanel />
      </div>
    );
  }

  const parsedDialogError = chatsError ? parseFloodWaitError(chatsError) : null;
  const parsedMediaError = currentMediaError ? parseFloodWaitError(currentMediaError) : null;

  return (
    <div className="space-y-4 h-full flex flex-col">
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold tracking-tight text-slate-900 dark:text-slate-50">
            {t.chatsTitle}
          </h1>
          <p className="mt-0.5 text-sm text-slate-500 dark:text-slate-400">
            {t.chatsSubtitle}
          </p>
        </div>
        <div className="flex items-center gap-2">
          {chatsLoadedOnce && (
            <span className="text-xs text-slate-500 dark:text-slate-400">
              {chats.length} · {chatsFromCache ? t.chatsCachedLabel : t.chatsLiveLabel}
            </span>
          )}
          <ActionButton
            variant="secondary"
            size="sm"
            visualState={chatsLoading ? "loading" : "idle"}
            loadingLabel={t.btnRefreshing}
            disabled={dialogFloodSecs > 0}
            icon={<RefreshCw className="w-3.5 h-3.5" />}
            onClick={() => loadChats(true)}
          >
            {dialogFloodSecs > 0
              ? `${t.btnRefreshChats} (${fmtCountdown(dialogFloodSecs, lang)})`
              : t.btnRefreshChats}
          </ActionButton>
        </div>
      </div>

      {/* FloodWait Banner (never wipes cached chats) */}
      {(dialogFloodSecs > 0 || mediaFloodSecs > 0) && (
        <div
          role="status"
          className="rounded-xl border border-amber-500/35 bg-amber-500/10 px-4 py-3 flex flex-wrap items-center justify-between gap-3 text-xs text-amber-800 dark:text-amber-200"
        >
          <div className="flex items-start gap-2.5">
            <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5 text-amber-500" />
            <div>
              <p className="font-semibold">{t.floodWaitTitle}</p>
              <p className="mt-0.5 opacity-90">{t.floodWaitBody}</p>
            </div>
          </div>
          <span className="font-mono font-semibold tabular-nums">
            {t.floodWaitCountdownPrefix}{" "}
            {fmtCountdown(Math.max(dialogFloodSecs, mediaFloodSecs), lang)}
          </span>
        </div>
      )}

      {/* Non-FloodWait chat error */}
      {chatsError && !parsedDialogError && (
        <div
          role="alert"
          className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-4 py-3 flex items-center justify-between gap-3 text-xs text-rose-700 dark:text-rose-300"
        >
          <span className="break-words">{chatsError}</span>
          <ActionButton variant="secondary" size="xs" onClick={() => loadChats(true)}>
            {t.mediaRetry}
          </ActionButton>
        </div>
      )}

      {/* Split 2-pane Browser */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-4 flex-1 min-h-[520px]">
        {/* Left Pane: Chats List */}
        <section className="lg:col-span-4 rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] flex flex-col overflow-hidden">
          <div className="p-3 border-b border-slate-200/80 dark:border-slate-800/80">
            <div className="relative">
              <Search className="w-3.5 h-3.5 text-slate-400 absolute top-1/2 -translate-y-1/2 start-3 pointer-events-none" />
              <input
                type="search"
                value={chatQuery}
                onChange={(e) => setChatQuery(e.target.value)}
                placeholder={t.chatsSearchPlaceholder}
                className="w-full h-8 ps-8 pe-3 rounded-lg text-xs bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700/80 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
              />
            </div>
          </div>

          <div className="flex-1 overflow-y-auto divide-y divide-slate-100 dark:divide-slate-800/60">
            {chatsLoading && chats.length === 0 ? (
              <div className="p-4 space-y-2.5">
                {[1, 2, 3, 4, 5].map((n) => (
                  <div
                    key={n}
                    className="h-11 rounded-lg bg-slate-100 dark:bg-slate-800/70 animate-pulse"
                  />
                ))}
              </div>
            ) : filteredChats.length === 0 ? (
              <div className="px-4 py-12 text-center">
                <MessageSquare className="w-7 h-7 mx-auto text-slate-300 dark:text-slate-700" />
                <p className="mt-2.5 text-xs font-medium text-slate-700 dark:text-slate-300">
                  {t.chatsEmptyTitle}
                </p>
                <p className="mt-1 text-[11px] text-slate-500 dark:text-slate-400">
                  {t.chatsEmptyDesc}
                </p>
              </div>
            ) : (
              filteredChats.map((chat) => {
                const active = selectedChatId === chat.id;
                return (
                  <button
                    key={chat.id}
                    type="button"
                    onClick={() => handleSelectChat(chat.id)}
                    className={`w-full text-start px-3.5 py-2.5 flex items-center gap-3 transition-colors cursor-pointer ${
                      active
                        ? "bg-sky-500/12 text-sky-700 dark:text-sky-300"
                        : "hover:bg-slate-50 dark:hover:bg-slate-800/50 text-slate-800 dark:text-slate-200"
                    }`}
                  >
                    <span
                      className={`w-8 h-8 rounded-lg flex items-center justify-center shrink-0 ${
                        active
                          ? "bg-sky-500/20 text-sky-600 dark:text-sky-300"
                          : "bg-slate-100 dark:bg-slate-800 text-slate-500 dark:text-slate-400"
                      }`}
                    >
                      {chat.kind === "channel" ? (
                        <Hash className="w-3.5 h-3.5" />
                      ) : chat.kind === "group" ? (
                        <Users className="w-3.5 h-3.5" />
                      ) : (
                        <MessageSquare className="w-3.5 h-3.5" />
                      )}
                    </span>
                    <div className="min-w-0 flex-1">
                      <div dir="auto" className="text-xs font-medium truncate">
                        {chat.title}
                      </div>
                      <div className="text-[11px] text-slate-500 dark:text-slate-400 truncate">
                        {chat.username ? `@${chat.username}` : chat.kind}
                      </div>
                    </div>
                  </button>
                );
              })
            )}
          </div>
        </section>

        {/* Right Pane: Selected Chat Media */}
        <section className="lg:col-span-8 rounded-xl border border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#131924] flex flex-col overflow-hidden">
          {selectedChat == null ? (
            <div className="flex-1 flex flex-col items-center justify-center p-8 text-center">
              <MessageSquare className="w-9 h-9 text-slate-300 dark:text-slate-700" />
              <p className="mt-3 text-sm font-medium text-slate-700 dark:text-slate-300">
                {t.chatsSelectPromptTitle}
              </p>
              <p className="mt-1 text-xs text-slate-500 dark:text-slate-400 max-w-sm">
                {t.chatsSelectPromptDesc}
              </p>
            </div>
          ) : (
            <>
              {/* Media toolbar */}
              <div className="px-4 py-3 border-b border-slate-200/80 dark:border-slate-800/80 space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0">
                    <h2
                      dir="auto"
                      className="text-sm font-semibold text-slate-900 dark:text-slate-100 truncate"
                    >
                      {selectedChat.title}
                    </h2>
                    <p className="text-[11px] text-slate-500 dark:text-slate-400">
                      {t.mediaSupportedNote}
                    </p>
                  </div>
                  <ActionButton
                    variant="ghost"
                    size="xs"
                    visualState={isMediaLoading ? "loading" : "idle"}
                    disabled={mediaFloodSecs > 0}
                    icon={<RefreshCw className="w-3.5 h-3.5" />}
                    onClick={() => loadChatMedia(selectedChat.id, false)}
                  >
                    {t.mediaRetry}
                  </ActionButton>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  <div className="relative flex-1 min-w-[180px]">
                    <Search className="w-3.5 h-3.5 text-slate-400 absolute top-1/2 -translate-y-1/2 start-3 pointer-events-none" />
                    <input
                      type="search"
                      value={mediaQuery}
                      onChange={(e) => setMediaQuery(e.target.value)}
                      placeholder={t.mediaSearchPlaceholder}
                      className="w-full h-8 ps-8 pe-3 rounded-lg text-xs bg-slate-50 dark:bg-[#0c1017] border border-slate-200 dark:border-slate-700/80 text-slate-900 dark:text-slate-100 focus:outline-none focus:ring-2 focus:ring-sky-500"
                    />
                  </div>
                  <div className="flex items-center gap-1 overflow-x-auto">
                    {(
                      [
                        ["all", t.mediaFilterAll],
                        ["video", t.mediaFilterVideo],
                        ["archive", t.mediaFilterArchive],
                        ["audio", t.mediaFilterAudio],
                        ["document", t.mediaFilterDocument],
                      ] as const
                    ).map(([key, label]) => (
                      <button
                        key={key}
                        type="button"
                        onClick={() => setMediaTypeFilter(key)}
                        className={`h-7 px-2.5 rounded-md text-xs font-medium whitespace-nowrap shrink-0 transition-colors cursor-pointer ${
                          mediaTypeFilter === key
                            ? "bg-sky-600 text-white dark:bg-sky-500 dark:text-slate-950"
                            : "text-slate-600 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800"
                        }`}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>
              </div>

              {/* Media Error Banner (distinguishes FloodWait / error from empty channel!) */}
              {currentMediaError && (
                <div
                  role="alert"
                  className="mx-4 mt-3 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs text-rose-700 dark:text-rose-300"
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <AlertTriangle className="w-4 h-4 shrink-0" />
                    <span className="break-words">
                      {parsedMediaError
                        ? `${t.floodWaitTitle} — ${t.floodWaitCountdownPrefix} ${fmtCountdown(
                            Math.max(mediaFloodSecs, parsedMediaError.seconds),
                            lang
                          )}`
                        : currentMediaError}
                    </span>
                  </div>
                  <ActionButton
                    variant="secondary"
                    size="xs"
                    disabled={mediaFloodSecs > 0}
                    onClick={() => loadChatMedia(selectedChat.id, false)}
                  >
                    {t.mediaRetry}
                  </ActionButton>
                </div>
              )}

              {/* Media Items List */}
              <div className="flex-1 overflow-y-auto divide-y divide-slate-100 dark:divide-slate-800/60">
                {isMediaLoading && (currentMediaState?.items.length ?? 0) === 0 ? (
                  <div className="p-4 space-y-2.5">
                    {[1, 2, 3, 4].map((n) => (
                      <div
                        key={n}
                        className="h-14 rounded-lg bg-slate-100 dark:bg-slate-800/70 animate-pulse"
                      />
                    ))}
                  </div>
                ) : filteredMedia.length === 0 && !currentMediaError ? (
                  <div className="px-6 py-14 text-center">
                    <FileText className="w-8 h-8 mx-auto text-slate-300 dark:text-slate-700" />
                    <p className="mt-3 text-sm font-medium text-slate-700 dark:text-slate-300">
                      {t.mediaEmptyTitle}
                    </p>
                    <p className="mt-1 text-xs text-slate-500 dark:text-slate-400 max-w-md mx-auto">
                      {t.mediaEmptyDesc}
                    </p>
                    {currentMediaState?.hasMore && (
                      <div className="mt-4">
                        <ActionButton
                          variant="secondary"
                          size="sm"
                          visualState={loadingMore ? "loading" : "idle"}
                          loadingLabel={t.mediaLoadingMore}
                          onClick={handleLoadMore}
                        >
                          {t.mediaLoadMore}
                        </ActionButton>
                      </div>
                    )}
                  </div>
                ) : (
                  <>
                    {filteredMedia.map((item) => {
                      const cat = classifyFileType(item.filename, item.mime_type);
                      const dlState = getMediaDownloadState(
                        snap?.jobs ?? [],
                        item.chat_id,
                        item.message_id,
                        connectingKeys
                      );
                      return (
                        <div
                          key={`${item.chat_id}:${item.message_id}`}
                          className="px-4 py-3 flex items-center justify-between gap-3 hover:bg-slate-50/80 dark:hover:bg-slate-800/35 transition-colors"
                        >
                          <div className="flex items-center gap-3 min-w-0">
                            <div className="w-9 h-9 rounded-lg bg-slate-100 dark:bg-slate-800/90 flex items-center justify-center shrink-0">
                              {fileCategoryIcon(cat)}
                            </div>
                            <div className="min-w-0">
                              <div
                                dir="auto"
                                className="text-xs sm:text-sm font-medium text-slate-900 dark:text-slate-100 truncate"
                              >
                                {item.filename}
                              </div>
                              <div className="text-[11px] text-slate-500 dark:text-slate-400 tabular-nums mt-0.5 flex flex-wrap items-center gap-x-1.5">
                                <span>{fmtBytes(item.size)}</span>
                                <span>·</span>
                                <span className="truncate max-w-[160px]">{item.mime_type}</span>
                                <span>·</span>
                                <span>{fmtDate(item.date_unix, lang)}</span>
                              </div>
                            </div>
                          </div>

                          <div className="shrink-0">
                            {dlState.kind === "connecting" ? (
                              <ActionButton
                                variant="primary"
                                size="xs"
                                visualState="loading"
                                loadingLabel={t.dlBtnConnecting}
                              />
                            ) : dlState.kind === "queued" ? (
                              <ActionButton
                                variant="secondary"
                                size="xs"
                                icon={<Loader2 className="w-3.5 h-3.5 animate-spin text-sky-500" />}
                                onClick={() => handleDownloadClick(item)}
                              >
                                {t.dlBtnQueued}
                              </ActionButton>
                            ) : dlState.kind === "downloading" ? (
                              <ActionButton
                                variant="secondary"
                                size="xs"
                                icon={<Download className="w-3.5 h-3.5 text-sky-500" />}
                                onClick={() => handleDownloadClick(item)}
                              >
                                <span className="tabular-nums">
                                  {t.dlBtnDownloading} {dlState.percent}%
                                </span>
                              </ActionButton>
                            ) : dlState.kind === "paused" ? (
                              <ActionButton
                                variant="secondary"
                                size="xs"
                                icon={<Pause className="w-3.5 h-3.5 text-amber-500" />}
                                onClick={() => handleDownloadClick(item)}
                              >
                                <span className="tabular-nums">
                                  {t.dlBtnPaused} ({dlState.percent}%)
                                </span>
                              </ActionButton>
                            ) : dlState.kind === "completed" ? (
                              <ActionButton
                                variant="success"
                                size="xs"
                                icon={<Check className="w-3.5 h-3.5" />}
                                onClick={() => handleDownloadClick(item)}
                              >
                                {t.dlBtnCompleted}
                              </ActionButton>
                            ) : dlState.kind === "failed" ? (
                              <ActionButton
                                variant="danger"
                                size="xs"
                                icon={<RotateCcw className="w-3.5 h-3.5" />}
                                onClick={() => handleDownloadClick(item)}
                              >
                                {t.dlBtnFailed}
                              </ActionButton>
                            ) : (
                              <ActionButton
                                variant="primary"
                                size="xs"
                                icon={<Download className="w-3.5 h-3.5" />}
                                onClick={() => handleDownloadClick(item)}
                              >
                                {dlState.kind === "cancelled" ? t.dlBtnCancelled : t.dlBtnIdle}
                              </ActionButton>
                            )}
                          </div>
                        </div>
                      );
                    })}

                    {/* Pagination Footer */}
                    {currentMediaState && (
                      <div className="px-4 py-3 flex items-center justify-between gap-2 bg-slate-50/70 dark:bg-[#0f141d]/70">
                        <span className="text-[11px] text-slate-500 dark:text-slate-400 tabular-nums">
                          {currentMediaState.items.length} {t.filesUnit} ·{" "}
                          {currentMediaState.scannedMessages} {t.mediaScannedCount}
                        </span>
                        {currentMediaState.hasMore && (
                          <ActionButton
                            variant="secondary"
                            size="xs"
                            visualState={loadingMore ? "loading" : "idle"}
                            loadingLabel={t.mediaLoadingMore}
                            disabled={mediaFloodSecs > 0}
                            onClick={handleLoadMore}
                          >
                            {t.mediaLoadMore}
                          </ActionButton>
                        )}
                      </div>
                    )}
                  </>
                )}
              </div>
            </>
          )}
        </section>
      </div>
    </div>
  );
}
