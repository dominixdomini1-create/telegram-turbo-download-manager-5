import React, { useState } from "react";
import {
  Activity,
  AlertCircle,
  CheckCircle2,
  Download,
  Globe,
  History,
  Info,
  LayoutDashboard,
  LogOut,
  MessageSquare,
  Moon,
  Settings,
  Sun,
  UserCheck,
  X,
  Zap,
} from "lucide-react";
import { AppProvider, useApp, type NavTab } from "./app/ctx";
import { fmtSpeed } from "./app/format";
import { tauriApi } from "./app/tauriBridge";
import { AboutView } from "./components/AboutView";
import { ActionButton } from "./components/ActionButton";
import { ConfirmDialog } from "./components/ConfirmDialog";
import { DashboardView } from "./components/DashboardView";
import { DownloadsView } from "./components/DownloadsView";
import { HistoryView } from "./components/HistoryView";
import { PerformanceMonitorView } from "./components/PerformanceMonitorView";
import { SettingsView } from "./components/SettingsView";
import { TelegramBrowserView } from "./components/TelegramBrowserView";

function DesktopShell() {
  const {
    isTauri,
    activeTab,
    setActiveTab,
    auth,
    setAuth,
    autoRestoring,
    refreshSessionDiagnostics,
    snap,
    settings,
    t,
    lang,
    toggleTheme,
    toggleLanguage,
    toasts,
    dismissToast,
    notify,
    clearTelegramCache,
  } = useApp();

  const [confirmLogout, setConfirmLogout] = useState(false);
  const [wipeCredsOnLogout, setWipeCredsOnLogout] = useState(false);
  const [loggingOut, setLoggingOut] = useState(false);

  const activeJobs = snap?.active_jobs ?? 0;
  const totalSpeed = snap?.total_speed_bps ?? 0;

  const navItems: { key: NavTab; label: string; icon: React.ReactNode; badge?: number }[] = [
    { key: "dashboard", label: t.navDashboard, icon: <LayoutDashboard className="w-4 h-4" /> },
    { key: "chats", label: t.navChats, icon: <MessageSquare className="w-4 h-4" /> },
    {
      key: "downloads",
      label: t.navDownloads,
      icon: <Download className="w-4 h-4" />,
      badge: activeJobs > 0 ? activeJobs : undefined,
    },
    { key: "history", label: t.navHistory, icon: <History className="w-4 h-4" /> },
    { key: "performance", label: t.navPerformance, icon: <Activity className="w-4 h-4" /> },
    { key: "settings", label: t.navSettings, icon: <Settings className="w-4 h-4" /> },
    { key: "about", label: t.navAbout, icon: <Info className="w-4 h-4" /> },
  ];

  const handleSignOut = async () => {
    setLoggingOut(true);
    try {
      if (isTauri) {
        await tauriApi.authLogout(wipeCredsOnLogout);
        await refreshSessionDiagnostics();
      }
      clearTelegramCache();
      setAuth({ step: "disconnected" });
      notify("info", t.authSignedOut);
    } catch (e) {
      notify("error", String(e));
    } finally {
      setLoggingOut(false);
      setConfirmLogout(false);
      setWipeCredsOnLogout(false);
    }
  };

  return (
    <div className="h-screen w-screen overflow-hidden flex bg-slate-50 dark:bg-[#0c1017] text-slate-900 dark:text-slate-100">
      {/* Persistent Desktop Sidebar */}
      <aside className="w-60 shrink-0 border-e border-slate-200 dark:border-slate-800/90 bg-white dark:bg-[#101620] flex flex-col">
        {/* Brand Header */}
        <div className="px-4 py-4 border-b border-slate-200/80 dark:border-slate-800/80 flex items-center gap-2.5">
          <div className="w-8 h-8 rounded-lg bg-sky-600 dark:bg-sky-500 text-white dark:text-slate-950 flex items-center justify-center shrink-0">
            <Zap className="w-4 h-4" />
          </div>
          <div className="min-w-0">
            <div dir="ltr" className="flex items-center gap-1.5 justify-start">
              <span className="text-sm font-semibold tracking-tight truncate">{t.appName}</span>
              <span className="text-[10px] font-mono font-semibold text-sky-600 dark:text-sky-400">
                {t.versionTag}
              </span>
            </div>
            <div className="text-[11px] text-slate-500 dark:text-slate-400 truncate">
              {t.appSubtitle}
            </div>
          </div>
        </div>

        {/* Navigation Links */}
        <nav aria-label="Main navigation" className="flex-1 p-2.5 space-y-1 overflow-y-auto">
          {navItems.map((item) => {
            const active = activeTab === item.key;
            return (
              <button
                key={item.key}
                type="button"
                aria-current={active ? "page" : undefined}
                onClick={() => setActiveTab(item.key)}
                className={`w-full h-9 px-3 rounded-lg text-xs font-medium flex items-center justify-between gap-2 transition-colors cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500 ${
                  active
                    ? "bg-sky-600 text-white dark:bg-sky-500/18 dark:text-sky-300"
                    : "text-slate-600 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800/60 hover:text-slate-900 dark:hover:text-slate-100"
                }`}
              >
                <span className="flex items-center gap-2.5 min-w-0">
                  <span className="shrink-0">{item.icon}</span>
                  <span className="truncate">{item.label}</span>
                </span>
                {item.badge != null && (
                  <span
                    className={`text-[11px] font-mono tabular-nums ${
                      active ? "opacity-95" : "text-sky-600 dark:text-sky-400"
                    }`}
                  >
                    {item.badge}
                  </span>
                )}
              </button>
            );
          })}
        </nav>

        {/* Bottom Account + Quick Controls */}
        <div className="p-3 border-t border-slate-200/80 dark:border-slate-800/80 space-y-2.5">
          {auth.step === "ready" ? (
            <div className="rounded-lg bg-slate-50 dark:bg-[#0c1017] border border-slate-200/80 dark:border-slate-800 px-3 py-2 flex items-center justify-between gap-2">
              <div className="min-w-0 flex items-center gap-2">
                <UserCheck className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
                <div className="min-w-0">
                  <div className="text-xs font-medium truncate">{auth.account.first_name}</div>
                  {auth.account.username && (
                    <div className="text-[10px] text-slate-500 dark:text-slate-400 truncate">
                      @{auth.account.username}
                    </div>
                  )}
                </div>
              </div>
              <ActionButton
                variant="ghost"
                size="xs"
                aria-label={t.authSignOut}
                title={t.authSignOut}
                icon={<LogOut className="w-3.5 h-3.5" />}
                onClick={() => setConfirmLogout(true)}
              />
            </div>
          ) : (
            <ActionButton
              variant="secondary"
              size="sm"
              className="w-full"
              onClick={() => setActiveTab("chats")}
            >
              {t.authSignInAction}
            </ActionButton>
          )}

          {/* Theme & Language quick toggles */}
          <div className="grid grid-cols-2 gap-1.5">
            <ActionButton
              variant="ghost"
              size="xs"
              className="w-full border border-slate-200/70 dark:border-slate-800"
              icon={
                settings.theme === "dark" ? (
                  <Sun className="w-3.5 h-3.5" />
                ) : (
                  <Moon className="w-3.5 h-3.5" />
                )
              }
              onClick={toggleTheme}
            >
              {settings.theme === "dark" ? t.setThemeLight : t.setThemeDark}
            </ActionButton>
            <ActionButton
              variant="ghost"
              size="xs"
              className="w-full border border-slate-200/70 dark:border-slate-800"
              icon={<Globe className="w-3.5 h-3.5" />}
              onClick={toggleLanguage}
            >
              {lang === "ar" ? "EN" : "العربية"}
            </ActionButton>
          </div>
        </div>
      </aside>

      {/* Main Content Area */}
      <div className="flex-1 min-w-0 flex flex-col overflow-hidden">
        {/* Compact Top Bar */}
        <header className="h-12 shrink-0 px-6 border-b border-slate-200/80 dark:border-slate-800/80 bg-white/80 dark:bg-[#101620]/80 backdrop-blur-xs flex items-center justify-between gap-4">
          <div className="flex items-center gap-3 text-xs text-slate-500 dark:text-slate-400 min-w-0">
            <span className="font-medium text-slate-700 dark:text-slate-200 whitespace-nowrap">
              {autoRestoring
                ? t.authAutoRestoring
                : auth.step === "ready"
                  ? t.authConnected
                  : t.authDisconnected}
            </span>
            <span>·</span>
            <span className="truncate">
              {isTauri ? t.runtimeConnectedShort : t.runtimeBrowserShort}
            </span>
          </div>

          <div className="flex items-center gap-4 text-xs tabular-nums shrink-0">
            <span dir="ltr" className="font-mono font-medium text-sky-600 dark:text-sky-400">
              {fmtSpeed(totalSpeed)}
            </span>
            <span className="text-slate-500 dark:text-slate-400 hidden sm:inline-flex items-center gap-1">
              <span dir="ltr" className="inline-flex items-center font-mono">
                {`${snap?.active_workers ?? 0} / ${snap?.global_workers_budget ?? settings.global_workers}`}
              </span>
              <span>{t.workersUnit}</span>
            </span>
          </div>
        </header>

        {/* Browser Preview Info Banner (only when opened outside Tauri) */}
        {!isTauri && (
          <div className="px-6 py-2 bg-amber-500/10 border-b border-amber-500/25 text-xs text-amber-800 dark:text-amber-200 flex items-center gap-2">
            <Info className="w-3.5 h-3.5 shrink-0 text-amber-500" />
            <span>{t.runtimeDisconnectedBanner}</span>
          </div>
        )}

        {/* Scrollable Active View */}
        <main className="flex-1 overflow-y-auto p-6">
          {activeTab === "dashboard" && <DashboardView />}
          {activeTab === "chats" && <TelegramBrowserView />}
          {activeTab === "downloads" && <DownloadsView />}
          {activeTab === "history" && <HistoryView />}
          {activeTab === "performance" && <PerformanceMonitorView />}
          {activeTab === "settings" && <SettingsView />}
          {activeTab === "about" && <AboutView />}
        </main>
      </div>

      {/* Floating Toast Notifications */}
      {toasts.length > 0 && (
        <div
          aria-live="polite"
          className="fixed bottom-4 end-4 z-50 flex flex-col gap-2 max-w-sm w-full pointer-events-none"
        >
          {toasts.map((toast) => (
            <div
              key={toast.id}
              className={`pointer-events-auto rounded-xl border px-3.5 py-2.5 shadow-lg text-xs flex items-center justify-between gap-2.5 bg-white dark:bg-[#131924] ${
                toast.kind === "error"
                  ? "border-rose-500/40 text-rose-700 dark:text-rose-300"
                  : toast.kind === "success"
                    ? "border-emerald-500/40 text-emerald-700 dark:text-emerald-300"
                    : "border-slate-200 dark:border-slate-700 text-slate-700 dark:text-slate-200"
              }`}
            >
              <div className="flex items-center gap-2 min-w-0">
                {toast.kind === "error" ? (
                  <AlertCircle className="w-4 h-4 shrink-0" />
                ) : toast.kind === "success" ? (
                  <CheckCircle2 className="w-4 h-4 shrink-0" />
                ) : (
                  <Info className="w-4 h-4 shrink-0 text-sky-500" />
                )}
                <span className="truncate">{toast.text}</span>
              </div>
              <button
                type="button"
                onClick={() => dismissToast(toast.id)}
                className="p-0.5 rounded text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 cursor-pointer"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>
          ))}
        </div>
      )}

      {/* Sign Out Confirmation */}
      <ConfirmDialog
        open={confirmLogout}
        title={t.authSignOutConfirmTitle}
        body={t.authSignOutConfirmBody}
        confirmLabel={t.authSignOut}
        cancelLabel={t.btnCancelAction}
        danger
        busy={loggingOut}
        onConfirm={handleSignOut}
        onClose={() => {
          setConfirmLogout(false);
          setWipeCredsOnLogout(false);
        }}
      >
        <label className="flex items-center gap-2 text-xs text-slate-600 dark:text-slate-300 cursor-pointer select-none">
          <input
            type="checkbox"
            checked={wipeCredsOnLogout}
            onChange={(e) => setWipeCredsOnLogout(e.target.checked)}
            className="w-3.5 h-3.5 accent-rose-600 rounded cursor-pointer"
          />
          <span>{t.authSignOutWipeCreds}</span>
        </label>
      </ConfirmDialog>
    </div>
  );
}

export default function App() {
  return (
    <AppProvider>
      <DesktopShell />
    </AppProvider>
  );
}
