import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { dict, type Dict, type Lang } from "./i18n";
import {
  areSettingsEqual,
  DEFAULT_SETTINGS,
  normalizeSettings,
  parseFloodWaitError,
} from "./settingsLogic";
import {
  isTauriRuntime,
  tauriApi,
  type AppSettings,
  type ChatSummary,
  type EngineSnapshot,
  type FullSessionDiagnostics,
  type LiveAuthState,
  type MediaItem,
} from "./tauriBridge";

export type NavTab =
  | "dashboard"
  | "chats"
  | "downloads"
  | "history"
  | "performance"
  | "settings"
  | "about";

export interface ToastMessage {
  id: number;
  kind: "success" | "error" | "info";
  text: string;
}

export interface ThroughputPoint {
  ts: number;
  bps: number;
  workers: number;
}

export interface CachedMediaState {
  items: MediaItem[];
  nextOffsetId: number | null;
  hasMore: boolean;
  scannedMessages: number;
  loadedOnce: boolean;
}

interface AppContextValue {
  isTauri: boolean;
  activeTab: NavTab;
  setActiveTab: (tab: NavTab) => void;
  auth: LiveAuthState;
  setAuth: React.Dispatch<React.SetStateAction<LiveAuthState>>;
  autoRestoring: boolean;
  authRestoreError: string | null;
  setAuthRestoreError: (msg: string | null) => void;
  sessionDiagnostics: FullSessionDiagnostics | null;
  refreshSessionDiagnostics: () => Promise<void>;
  snap: EngineSnapshot | null;
  settings: AppSettings;
  settingsLoadError: string | null;
  t: Dict;
  lang: Lang;
  isRtl: boolean;
  refreshSnapshot: () => Promise<void>;
  reloadSettings: () => Promise<void>;
  applySettings: (next: AppSettings) => Promise<AppSettings>;
  toggleTheme: () => Promise<void>;
  toggleLanguage: () => Promise<void>;
  toasts: ToastMessage[];
  notify: (kind: ToastMessage["kind"], text: string) => void;
  dismissToast: (id: number) => void;
  throughputHistory: ThroughputPoint[];

  // Shared Telegram dialog/media/avatar cache so switching tabs never re-triggers getDialogs
  chats: ChatSummary[];
  chatsFromCache: boolean;
  chatsLoadedOnce: boolean;
  chatsLoading: boolean;
  chatsError: string | null;
  dialogFloodUntil: number | null;
  mediaFloodUntil: number | null;
  selectedChatId: number | null;
  setSelectedChatId: (id: number | null) => void;
  mediaByChat: Record<number, CachedMediaState>;
  avatarByChat: Record<number, string | null>;
  loadChatAvatar: (chatId: number) => Promise<void>;
  upsertResolvedChat: (chat: ChatSummary) => void;
  loadChats: (forceRefresh?: boolean) => Promise<void>;
  loadChatMedia: (chatId: number, append?: boolean) => Promise<void>;
  mediaLoadingChatId: number | null;
  mediaErrorByChat: Record<number, string | null>;
  clearTelegramCache: () => void;
}

const PREVIEW_STORAGE_KEY = "telegram_turbo_v12_preview_settings";
const MAX_THROUGHPUT_SAMPLES = 90;

const Ctx = createContext<AppContextValue | null>(null);

function loadPreviewSettings(): AppSettings {
  try {
    const raw =
      localStorage.getItem(PREVIEW_STORAGE_KEY) ||
      localStorage.getItem("telegram_turbo_v11_preview_settings");
    if (!raw) return { ...DEFAULT_SETTINGS };
    return normalizeSettings(JSON.parse(raw) as Partial<AppSettings>);
  } catch {
    return { ...DEFAULT_SETTINGS };
  }
}

export function AppProvider({ children }: { children: React.ReactNode }) {
  const isTauri = useMemo(() => isTauriRuntime(), []);
  const [activeTab, setActiveTab] = useState<NavTab>("dashboard");
  const [auth, setAuth] = useState<LiveAuthState>({ step: "disconnected" });
  const [autoRestoring, setAutoRestoring] = useState(false);
  const [authRestoreError, setAuthRestoreError] = useState<string | null>(null);
  const [sessionDiagnostics, setSessionDiagnostics] = useState<FullSessionDiagnostics | null>(null);
  const [snap, setSnap] = useState<EngineSnapshot | null>(null);
  const [settings, setSettings] = useState<AppSettings>(() =>
    isTauri ? { ...DEFAULT_SETTINGS } : loadPreviewSettings()
  );
  const [settingsLoadError, setSettingsLoadError] = useState<string | null>(null);
  const [toasts, setToasts] = useState<ToastMessage[]>([]);
  const [throughputHistory, setThroughputHistory] = useState<ThroughputPoint[]>([]);

  // Telegram browser cache persisted across tab switches
  const [chats, setChats] = useState<ChatSummary[]>([]);
  const [chatsFromCache, setChatsFromCache] = useState(false);
  const [chatsLoadedOnce, setChatsLoadedOnce] = useState(false);
  const [chatsLoading, setChatsLoading] = useState(false);
  const [chatsError, setChatsError] = useState<string | null>(null);
  const [dialogFloodUntil, setDialogFloodUntil] = useState<number | null>(null);
  const [mediaFloodUntil, setMediaFloodUntil] = useState<number | null>(null);
  const [selectedChatId, setSelectedChatId] = useState<number | null>(null);
  const [mediaByChat, setMediaByChat] = useState<Record<number, CachedMediaState>>({});
  const [avatarByChat, setAvatarByChat] = useState<Record<number, string | null>>({});
  const [mediaLoadingChatId, setMediaLoadingChatId] = useState<number | null>(null);
  const [mediaErrorByChat, setMediaErrorByChat] = useState<Record<number, string | null>>({});

  const toastSeq = useRef(1);
  const chatsInFlight = useRef(false);
  const avatarInFlight = useRef<Set<number>>(new Set());
  const autoRestoreAttemptedRef = useRef(false);
  const restoredPendingRef = useRef(false);
  const settingsVersionRef = useRef(0);

  const dismissToast = useCallback((id: number) => {
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const notify = useCallback((kind: ToastMessage["kind"], text: string) => {
    const id = toastSeq.current++;
    setToasts((prev) => [...prev.slice(-3), { id, kind, text }]);
    window.setTimeout(() => {
      setToasts((prev) => prev.filter((item) => item.id !== id));
    }, 5200);
  }, []);

  // Synchronize document direction, lang, and dark class immediately whenever settings change.
  useEffect(() => {
    const lang = settings.language === "en" ? "en" : "ar";
    document.documentElement.lang = lang;
    document.documentElement.dir = lang === "ar" ? "rtl" : "ltr";
    document.documentElement.classList.toggle("dark", settings.theme === "dark");
  }, [settings.language, settings.theme]);

  const refreshSessionDiagnostics = useCallback(async () => {
    if (!isTauri) return;
    try {
      const diag = await tauriApi.authDiagnostics();
      setSessionDiagnostics(diag);
    } catch {
      // ignore transient diagnostics error
    }
  }, [isTauri]);

  const refreshSnapshot = useCallback(async () => {
    if (!isTauri) return;
    const verBefore = settingsVersionRef.current;
    try {
      const s = await tauriApi.snapshot();
      const normalized = normalizeSettings(s.settings);
      setSnap({ ...s, settings: normalized });
      if (verBefore === settingsVersionRef.current) {
        setSettings((prev) => (areSettingsEqual(prev, normalized) ? prev : normalized));
      }
      if (s.dialog_flood_wait_secs && s.dialog_flood_wait_secs > 0) {
        setDialogFloodUntil(Date.now() + s.dialog_flood_wait_secs * 1000);
      }
      if (normalized.perf_monitoring) {
        setThroughputHistory((prev) => {
          const next = [
            ...prev,
            { ts: Date.now(), bps: s.total_speed_bps, workers: s.active_workers },
          ];
          return next.length > MAX_THROUGHPUT_SAMPLES
            ? next.slice(next.length - MAX_THROUGHPUT_SAMPLES)
            : next;
        });
      }
    } catch {
      // Ignore transient poll errors when desktop bridge is restarting
    }
  }, [isTauri]);

  // V12 Startup: hydrate persisted SQLite settings immediately, fetch snapshot + diagnostics,
  // and automatically restore saved DPAPI session.
  useEffect(() => {
    if (!isTauri) return;
    refreshSnapshot();
    refreshSessionDiagnostics();

    if (!autoRestoreAttemptedRef.current) {
      autoRestoreAttemptedRef.current = true;
      setAutoRestoring(true);
      (async () => {
        const bootVer = settingsVersionRef.current;
        try {
          let loadedSettings = DEFAULT_SETTINGS;
          try {
            const raw = await tauriApi.getSettings();
            loadedSettings = normalizeSettings(raw);
            setSettingsLoadError(null);
            if (bootVer === settingsVersionRef.current) {
              setSettings((prev) =>
                areSettingsEqual(prev, loadedSettings) ? prev : loadedSettings
              );
            }
          } catch (settingsErr) {
            setSettingsLoadError(String(settingsErr));
          }
          const langAtBoot: Lang = loadedSettings.language === "en" ? "en" : "ar";
          const d = dict[langAtBoot];

          const res = await tauriApi.authAutoRestore();
          setAuth(res.state);
          if (res.restored && res.state.step === "ready") {
            setAuthRestoreError(null);
            notify("success", d.authSessionRestored);
            if (res.migrated_from_v11) {
              notify("info", d.authMigratedFromV11);
            } else if (res.recovered_from_backup) {
              notify("info", d.authRecoveredFromBackup);
            }
          } else if (res.error) {
            setAuthRestoreError(res.error);
          }
          await refreshSessionDiagnostics();
        } catch (e) {
          setAuthRestoreError(String(e));
        } finally {
          setAutoRestoring(false);
        }
      })();
    }

    const timer = window.setInterval(refreshSnapshot, 750);
    return () => window.clearInterval(timer);
  }, [isTauri, notify, refreshSessionDiagnostics, refreshSnapshot]);

  // Retry saved DPAPI session restore automatically when OS connectivity returns after an offline boot
  useEffect(() => {
    if (!isTauri || auth.step !== "disconnected") return;
    let retrying = false;
    const onOnline = async () => {
      if (retrying) return;
      retrying = true;
      setAutoRestoring(true);
      try {
        const res = await tauriApi.authAutoRestore();
        setAuth(res.state);
        if (res.restored && res.state.step === "ready") {
          setAuthRestoreError(null);
          notify("success", dict[settings.language === "en" ? "en" : "ar"].authSessionRestored);
        } else if (res.error) {
          setAuthRestoreError(res.error);
        }
        await refreshSessionDiagnostics();
      } catch (e) {
        setAuthRestoreError(String(e));
      } finally {
        setAutoRestoring(false);
        retrying = false;
      }
    };
    window.addEventListener("online", onOnline);
    return () => window.removeEventListener("online", onOnline);
  }, [isTauri, auth.step, notify, refreshSessionDiagnostics, settings.language]);

  // Auto-restore pending tasks once Telegram auth becomes ready
  useEffect(() => {
    if (!isTauri || auth.step !== "ready" || restoredPendingRef.current) return;
    restoredPendingRef.current = true;
    tauriApi
      .restorePending()
      .then(() => refreshSnapshot())
      .catch(() => {});
  }, [isTauri, auth.step, refreshSnapshot]);

  const reloadSettings = useCallback(async () => {
    const ver = ++settingsVersionRef.current;
    if (!isTauri) {
      const loaded = loadPreviewSettings();
      setSettingsLoadError(null);
      setSettings((prev) => (areSettingsEqual(prev, loaded) ? prev : loaded));
      return;
    }
    try {
      const raw = await tauriApi.getSettings();
      const normalized = normalizeSettings(raw);
      if (ver === settingsVersionRef.current) {
        setSettingsLoadError(null);
        setSettings((prev) => (areSettingsEqual(prev, normalized) ? prev : normalized));
      }
    } catch (e) {
      setSettingsLoadError(String(e));
    }
  }, [isTauri]);

  const applySettings = useCallback(
    async (next: AppSettings): Promise<AppSettings> => {
      const ver = ++settingsVersionRef.current;
      if (!isTauri) {
        const normalized = normalizeSettings(next);
        setSettings((prev) => (areSettingsEqual(prev, normalized) ? prev : normalized));
        try {
          localStorage.setItem(PREVIEW_STORAGE_KEY, JSON.stringify(normalized));
        } catch {
          // ignore storage quota errors
        }
        return normalized;
      }
      const saved = await tauriApi.updateSettings(next);
      const normalized = normalizeSettings(saved);
      if (ver === settingsVersionRef.current) {
        setSettingsLoadError(null);
        setSettings((prev) => (areSettingsEqual(prev, normalized) ? prev : normalized));
      }
      await refreshSnapshot();
      return normalized;
    },
    [isTauri, refreshSnapshot]
  );

  const toggleTheme = useCallback(async () => {
    const next: AppSettings = {
      ...settings,
      theme: settings.theme === "dark" ? "light" : "dark",
    };
    try {
      await applySettings(next);
    } catch (e) {
      notify("error", String(e));
    }
  }, [settings, applySettings, notify]);

  const toggleLanguage = useCallback(async () => {
    const next: AppSettings = {
      ...settings,
      language: settings.language === "ar" ? "en" : "ar",
    };
    try {
      await applySettings(next);
    } catch (e) {
      notify("error", String(e));
    }
  }, [settings, applySettings, notify]);

  const loadChats = useCallback(
    async (forceRefresh = false) => {
      if (!isTauri || auth.step !== "ready") return;
      if (chatsInFlight.current) return;
      if (forceRefresh && dialogFloodUntil && dialogFloodUntil > Date.now()) {
        return;
      }
      chatsInFlight.current = true;
      setChatsLoading(true);
      setChatsError(null);
      try {
        const res = await tauriApi.listChats(150, forceRefresh);
        setChats(res.chats);
        setChatsFromCache(res.from_cache);
        setChatsLoadedOnce(true);
        if (res.flood_wait_remaining_secs && res.flood_wait_remaining_secs > 0) {
          setDialogFloodUntil(Date.now() + res.flood_wait_remaining_secs * 1000);
        } else {
          setDialogFloodUntil(null);
        }
        if (res.warning) {
          setChatsError(res.warning);
        }
      } catch (e) {
        const msg = String(e);
        const fw = parseFloodWaitError(msg);
        if (fw) {
          setDialogFloodUntil(Date.now() + fw.seconds * 1000);
        }
        setChatsError(msg);
      } finally {
        chatsInFlight.current = false;
        setChatsLoading(false);
      }
    },
    [isTauri, auth.step, dialogFloodUntil]
  );

  const upsertResolvedChat = useCallback((chat: ChatSummary) => {
    setChats((prev) => {
      if (prev.some((c) => c.id === chat.id)) {
        return prev.map((c) => (c.id === chat.id ? { ...c, ...chat } : c));
      }
      return [chat, ...prev];
    });
  }, []);

  const loadChatAvatar = useCallback(
    async (chatId: number) => {
      if (!isTauri || auth.step !== "ready") return;
      if (avatarByChat[chatId] !== undefined || avatarInFlight.current.has(chatId)) {
        return;
      }
      avatarInFlight.current.add(chatId);
      try {
        const url = await tauriApi.getChatAvatar(chatId);
        setAvatarByChat((prev) => ({ ...prev, [chatId]: url ?? null }));
      } catch {
        setAvatarByChat((prev) => ({ ...prev, [chatId]: null }));
      } finally {
        avatarInFlight.current.delete(chatId);
      }
    },
    [isTauri, auth.step, avatarByChat]
  );

  const loadChatMedia = useCallback(
    async (chatId: number, append = false) => {
      if (!isTauri || auth.step !== "ready") return;
      if (mediaFloodUntil && mediaFloodUntil > Date.now()) return;
      const existing = mediaByChat[chatId];
      const offsetId = append ? (existing?.nextOffsetId ?? null) : null;
      setMediaLoadingChatId(chatId);
      setMediaErrorByChat((prev) => ({ ...prev, [chatId]: null }));
      try {
        const page = await tauriApi.listMedia(chatId, 50, offsetId);
        setMediaFloodUntil(null);
        setMediaByChat((prev) => {
          const prevItems = append ? (prev[chatId]?.items ?? []) : [];
          const seen = new Set(prevItems.map((m) => m.message_id));
          const merged = [
            ...prevItems,
            ...page.items.filter((m) => !seen.has(m.message_id)),
          ];
          return {
            ...prev,
            [chatId]: {
              items: merged,
              nextOffsetId: page.next_offset_id ?? null,
              hasMore: page.has_more,
              scannedMessages:
                (append ? (prev[chatId]?.scannedMessages ?? 0) : 0) +
                page.scanned_messages,
              loadedOnce: true,
            },
          };
        });
      } catch (e) {
        const msg = String(e);
        const fw = parseFloodWaitError(msg);
        if (fw) {
          if (fw.scope === "dialogs") {
            setDialogFloodUntil(Date.now() + fw.seconds * 1000);
          } else {
            setMediaFloodUntil(Date.now() + fw.seconds * 1000);
          }
        }
        setMediaErrorByChat((prev) => ({ ...prev, [chatId]: msg }));
      } finally {
        setMediaLoadingChatId((cur) => (cur === chatId ? null : cur));
      }
    },
    [isTauri, auth.step, mediaByChat, mediaFloodUntil]
  );

  const clearTelegramCache = useCallback(() => {
    setChats([]);
    setChatsLoadedOnce(false);
    setChatsFromCache(false);
    setChatsError(null);
    setSelectedChatId(null);
    setMediaByChat({});
    setAvatarByChat({});
    setMediaErrorByChat({});
    setDialogFloodUntil(null);
    setMediaFloodUntil(null);
    restoredPendingRef.current = false;
  }, []);

  const lang: Lang = settings.language === "en" ? "en" : "ar";
  const t = dict[lang];

  const value: AppContextValue = {
    isTauri,
    activeTab,
    setActiveTab,
    auth,
    setAuth,
    autoRestoring,
    authRestoreError,
    setAuthRestoreError,
    sessionDiagnostics,
    refreshSessionDiagnostics,
    snap,
    settings,
    settingsLoadError,
    t,
    lang,
    isRtl: lang === "ar",
    refreshSnapshot,
    reloadSettings,
    applySettings,
    toggleTheme,
    toggleLanguage,
    toasts,
    notify,
    dismissToast,
    throughputHistory,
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
    avatarByChat,
    loadChatAvatar,
    upsertResolvedChat,
    loadChats,
    loadChatMedia,
    mediaLoadingChatId,
    mediaErrorByChat,
    clearTelegramCache,
  };

  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function useApp(): AppContextValue {
  const ctx = useContext(Ctx);
  if (!ctx) {
    throw new Error("useApp must be used inside AppProvider");
  }
  return ctx;
}
