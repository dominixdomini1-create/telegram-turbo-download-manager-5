import { useEffect, useRef, useState } from "react";
import {
  Activity,
  Download,
  Gauge,
  History as HistoryIcon,
  Languages,
  LogOut,
  MessagesSquare,
  Moon,
  Pause,
  Play,
  RefreshCw,
  Settings as SettingsIcon,
  Sun,
  Trash2,
  XCircle,
} from "lucide-react";
import { AppProvider, useApp } from "./app/ctx";
import { fmtBytes, fmtSpeed } from "./app/format";
import type { Dict } from "./app/i18n";
import { tauriApi, type ChatSummary, type MediaItem } from "./app/tauriBridge";
import { cn } from "./utils/cn";

const NAV: Array<[string, keyof Dict, typeof Gauge]> = [
  ["dashboard", "nav_dashboard", Gauge],
  ["downloads", "nav_downloads", Download],
  ["browse", "nav_browse", MessagesSquare],
  ["history", "nav_history", HistoryIcon],
  ["diagnostics", "nav_diagnostics", Activity],
  ["settings", "nav_settings", SettingsIcon],
];

function LoginView() {
  const { auth, setAuth, t } = useApp();
  const [apiId, setApiId] = useState("");
  const [apiHash, setApiHash] = useState("");
  const [phone, setPhone] = useState("");
  const [code, setCode] = useState("");
  const [password, setPassword] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const run = async (fn: () => Promise<void>) => {
    setErr(null);
    setBusy(true);
    try {
      await fn();
    } catch (e) {
      setErr(String(e));
      void tauriApi.authStatus().then(setAuth).catch(() => {});
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mx-auto flex max-w-md flex-col gap-4 p-8">
      <h2 className="text-xl font-semibold">{t("loginTitle")}</h2>
      {err && <div className="rounded-lg border border-red-500/40 bg-red-500/10 p-3 text-sm text-red-400">{err}</div>}
      {auth.step === "disconnected" && (
        <>
          <input className="rounded-lg border border-line bg-panel2 px-3 py-2 text-sm" placeholder={t("apiId")} value={apiId} onChange={(e) => setApiId(e.target.value)} />
          <input className="rounded-lg border border-line bg-panel2 px-3 py-2 text-sm" type="password" placeholder={t("apiHash")} value={apiHash} onChange={(e) => setApiHash(e.target.value)} />
          <input className="rounded-lg border border-line bg-panel2 px-3 py-2 text-sm" placeholder={t("phone")} value={phone} onChange={(e) => setPhone(e.target.value)} />
          <div className="flex gap-2">
            <button disabled={busy} className="flex-1 rounded-lg bg-accent px-4 py-2 text-sm font-medium text-accent-fg" onClick={() => void run(async () => setAuth(await tauriApi.authRequestCode(Number(apiId), apiHash, phone)))}>
              {t("sendCode")}
            </button>
            <button disabled={busy} className="rounded-lg border border-line bg-panel2 px-4 py-2 text-sm" onClick={() => void run(async () => setAuth(await tauriApi.authRestore(Number(apiId), apiHash)))}>
              {t("restoreSession")}
            </button>
          </div>
        </>
      )}
      {auth.step === "awaiting_code" && (
        <>
          <input className="rounded-lg border border-line bg-panel2 px-3 py-2 text-sm" placeholder={t("codeLabel")} value={code} onChange={(e) => setCode(e.target.value)} />
          <button disabled={busy} className="rounded-lg bg-accent px-4 py-2 text-sm font-medium text-accent-fg" onClick={() => void run(async () => setAuth(await tauriApi.authVerifyCode(code)))}>
            {t("verifyCode")}
          </button>
        </>
      )}
      {auth.step === "awaiting_password" && (
        <>
          {auth.hint && <div className="text-xs text-mute">Hint: {auth.hint}</div>}
          <input className="rounded-lg border border-line bg-panel2 px-3 py-2 text-sm" type="password" placeholder={t("passwordLabel")} value={password} onChange={(e) => setPassword(e.target.value)} />
          <button disabled={busy} className="rounded-lg bg-accent px-4 py-2 text-sm font-medium text-accent-fg" onClick={() => void run(async () => setAuth(await tauriApi.authVerify2fa(password)))}>
            {t("verify2fa")}
          </button>
        </>
      )}
    </div>
  );
}

function Shell() {
  const { snap, auth, refresh, t } = useApp();
  const [page, setPage] = useState("dashboard");
  const [chats, setChats] = useState<ChatSummary[]>([]);
  const [media, setMedia] = useState<MediaItem[]>([]);
  const [selectedChat, setSelectedChat] = useState<number | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const restoredRef = useRef(false);

  useEffect(() => {
    if (auth.step === "ready" && !restoredRef.current) {
      restoredRef.current = true;
      void tauriApi
        .restorePending()
        .then(refresh)
        .catch((e) => {
          restoredRef.current = false;
          setMsg(`Restore pending tasks failed: ${String(e)}`);
        });
    }
    if (auth.step === "disconnected") {
      restoredRef.current = false;
    }
  }, [auth.step, refresh]);

  const settings = snap?.settings;

  const runAction = (fn: () => Promise<unknown>) => {
    void fn()
      .then(() => refresh())
      .catch((e) => setMsg(`Action failed: ${String(e)}`));
  };

  const patchSettings = async (patch: Partial<NonNullable<typeof settings>>) => {
    if (!settings) return;
    try {
      await tauriApi.updateSettings({ ...settings, ...patch });
      await refresh();
    } catch (e) {
      setMsg(`Failed to save settings: ${String(e)}`);
    }
  };

  if (auth.step !== "ready") {
    return (
      <div className="flex h-full flex-col">
        <LoginView />
      </div>
    );
  }

  return (
    <div className="flex h-full">
      <nav className="flex w-56 shrink-0 flex-col gap-1 border-e border-line bg-panel p-3">
        <div className="mb-3 px-2 text-sm font-semibold">{t("appName")}</div>
        {NAV.map(([id, key, Icon]) => (
          <button
            key={id}
            onClick={() => setPage(id)}
            className={cn("flex items-center gap-3 rounded-lg px-3 py-2 text-sm", page === id ? "bg-accent/15 text-accent" : "text-mute hover:bg-panel2 hover:text-fg")}
          >
            <Icon size={17} />
            <span>{t(key)}</span>
          </button>
        ))}
        <button className="mt-auto flex items-center gap-2 rounded-lg px-3 py-2 text-sm text-red-400 hover:bg-panel2" onClick={() => runAction(() => tauriApi.authLogout())}>
          <LogOut size={16} />
          <span>{t("logout")}</span>
        </button>
      </nav>

      <div className="flex min-w-0 flex-1 flex-col">
        <header className="flex items-center justify-between border-b border-line bg-panel px-5 py-3">
          <div className="text-sm font-medium">{auth.account.first_name} {auth.account.username ? `(@${auth.account.username})` : ""}</div>
          <div className="flex items-center gap-2">
            <span className="num rounded-lg bg-panel2 px-3 py-1 text-sm font-medium text-accent">↓ {fmtSpeed(snap?.total_speed_bps ?? 0)}</span>
            <button className="rounded-lg border border-line bg-panel2 p-2" onClick={() => void patchSettings({ language: settings?.language === "ar" ? "en" : "ar" })} title={t("language")}>
              <Languages size={16} />
            </button>
            <button className="rounded-lg border border-line bg-panel2 p-2" onClick={() => void patchSettings({ theme: settings?.theme === "dark" ? "light" : "dark" })} title={t("theme")}>
              {settings?.theme === "dark" ? <Sun size={16} /> : <Moon size={16} />}
            </button>
          </div>
        </header>

        <main className="min-h-0 flex-1 overflow-auto p-5">
          {msg && <div className="mb-4 rounded-lg border border-accent/40 bg-accent/10 px-3 py-2 text-sm">{msg}</div>}

          {page === "dashboard" && (
            <div className="grid gap-4 md:grid-cols-4">
              <div className="rounded-xl border border-line bg-panel p-4"><div className="text-xs text-mute">{t("activeDownloads")}</div><div className="mt-1 text-2xl font-bold">{snap?.active_jobs ?? 0}</div></div>
              <div className="rounded-xl border border-line bg-panel p-4"><div className="text-xs text-mute">{t("totalSpeed")}</div><div className="mt-1 text-2xl font-bold text-accent">{fmtSpeed(snap?.total_speed_bps ?? 0)}</div></div>
              <div className="rounded-xl border border-line bg-panel p-4"><div className="text-xs text-mute">{t("peakJobs")}</div><div className="mt-1 text-2xl font-bold">{snap?.peak_running ?? 0}</div></div>
              <div className="rounded-xl border border-line bg-panel p-4"><div className="text-xs text-mute">{t("completedFiles")}</div><div className="mt-1 text-2xl font-bold">{snap?.history.length ?? 0}</div></div>
            </div>
          )}

          {page === "downloads" && (
            <div className="flex flex-col gap-3">
              {(!snap || snap.jobs.length === 0) && <div className="text-sm text-mute">{t("noJobs")}</div>}
              {snap?.jobs.map((j) => {
                const p = j.progress;
                const pct = p && p.total_bytes > 0 ? Math.min(100, (p.done_bytes / p.total_bytes) * 100) : 0;
                return (
                  <div key={j.id} className="rounded-xl border border-line bg-panel p-4">
                    <div className="flex items-center justify-between gap-2">
                      <div className="truncate font-medium">{j.filename}</div>
                      <div className="flex items-center gap-2">
                        <span className="rounded bg-panel2 px-2 py-0.5 text-xs">{j.status.status}</span>
                        <button onClick={() => runAction(() => tauriApi.pause(j.id))} title={t("pause")}><Pause size={15} /></button>
                        <button onClick={() => runAction(() => tauriApi.resume(j.id))} title={t("resume")}><Play size={15} /></button>
                        <button onClick={() => runAction(() => tauriApi.cancel(j.id))} title={t("cancel")}><XCircle size={15} /></button>
                        <button onClick={() => runAction(() => tauriApi.remove(j.id))} title={t("remove")}><Trash2 size={15} /></button>
                      </div>
                    </div>
                    <div className="mt-2 h-2 w-full overflow-hidden rounded bg-panel2">
                      <div className="h-full bg-accent transition-all" style={{ width: `${pct.toFixed(1)}%` }} />
                    </div>
                    <div className="mt-2 flex justify-between text-xs text-mute">
                      <span>{fmtBytes(p?.done_bytes ?? 0)} / {fmtBytes(j.size_bytes)} ({pct.toFixed(1)}%) · Chunks: {p?.chunks_done ?? 0}/{p?.chunks_total ?? 0}</span>
                      <span>
                        {fmtSpeed(p?.instant_bps ?? 0)} (avg {fmtSpeed(p?.avg_bps ?? 0)}) · W: {p?.workers_active ?? 0}/{p?.workers_target ?? 0} · DC{p?.dc ?? 0}
                        {p?.flood_wait_remaining_secs ? ` · FloodWait ${Math.ceil(p.flood_wait_remaining_secs)}s` : ""}
                      </span>
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          {page === "browse" && (
            <div className="grid gap-4 md:grid-cols-3">
              <div className="flex flex-col gap-2 rounded-xl border border-line bg-panel p-3">
                <button className="flex items-center justify-center gap-2 rounded-lg bg-accent px-3 py-2 text-sm text-accent-fg" onClick={() => void tauriApi.listChats().then(setChats).catch((e) => setMsg(`Failed to load chats: ${String(e)}`))}>
                  <RefreshCw size={15} /> {t("refreshChats")}
                </button>
                {chats.map((c) => (
                  <button
                    key={c.id}
                    onClick={() => {
                      setSelectedChat(c.id);
                      void tauriApi.listMedia(c.id).then(setMedia).catch((e) => setMsg(`Failed to load media: ${String(e)}`));
                    }}
                    className={cn("rounded-lg px-3 py-2 text-start text-sm", selectedChat === c.id ? "bg-accent/15 text-accent" : "hover:bg-panel2")}
                  >
                    <div className="truncate font-medium">{c.title}</div>
                    <div className="text-xs text-mute">{c.kind}</div>
                  </button>
                ))}
              </div>
              <div className="flex flex-col gap-2 md:col-span-2">
                {media.map((m) => (
                  <div key={`${m.chat_id}-${m.message_id}`} className="flex items-center justify-between rounded-xl border border-line bg-panel p-3">
                    <div className="min-w-0">
                      <div className="truncate text-sm font-medium">{m.filename}</div>
                      <div className="text-xs text-mute">{fmtBytes(m.size)} · {m.mime_type}</div>
                    </div>
                    <button
                      className="rounded-lg bg-accent px-3 py-1.5 text-xs font-medium text-accent-fg"
                      onClick={async () => {
                        try {
                          await tauriApi.enqueue(m.chat_id, m.message_id);
                          setMsg(`Queued: ${m.filename}`);
                          setPage("downloads");
                        } catch (e) {
                          setMsg(`Failed to queue ${m.filename}: ${String(e)}`);
                        }
                      }}
                    >
                      {t("download")}
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {page === "history" && (
            <div className="flex flex-col gap-2">
              {(!snap || snap.history.length === 0) && <div className="text-sm text-mute">{t("noHistory")}</div>}
              {snap?.history.map((h) => (
                <div key={h.id} className="rounded-xl border border-line bg-panel p-3 text-sm">
                  <div className="font-medium">{h.filename}</div>
                  <div className="text-xs text-mute">{fmtBytes(h.size_bytes)} · Avg: {fmtSpeed(h.avg_speed_bps)} · {h.dest_path}</div>
                  {h.sha256 && <div className="mt-1 font-mono text-[11px] text-mute">SHA-256: {h.sha256}</div>}
                </div>
              ))}
            </div>
          )}

          {page === "diagnostics" && (
            <div className="rounded-xl border border-line bg-panel p-4">
              <h3 className="mb-3 text-sm font-semibold">{t("telemetryTitle")}</h3>
              <pre className="max-h-96 overflow-auto rounded-lg bg-panel2 p-3 font-mono text-xs">{(snap?.logs ?? []).join("\n")}</pre>
            </div>
          )}

          {page === "settings" && settings && (
            <div className="flex max-w-xl flex-col gap-4 rounded-xl border border-line bg-panel p-5 text-sm">
              <label className="flex flex-col gap-1">
                <span>{t("downloadDir")}</span>
                <div className="flex gap-2">
                  <input className="flex-1 rounded-lg border border-line bg-panel2 px-3 py-2" value={settings.download_dir} onChange={(e) => void patchSettings({ download_dir: e.target.value })} />
                  <button className="rounded-lg border border-line bg-panel2 px-3 py-2" onClick={async () => { const d = await tauriApi.pickFolder(); if (d) await patchSettings({ download_dir: d }); }}>{t("browseFolder")}</button>
                </div>
              </label>
              <label className="flex items-center justify-between">
                <span>{t("maxConcurrent")}</span>
                <input type="number" min={1} max={8} className="w-24 rounded-lg border border-line bg-panel2 px-3 py-1" value={settings.max_concurrent} onChange={(e) => void patchSettings({ max_concurrent: Number(e.target.value) })} />
              </label>
              <label className="flex items-center justify-between">
                <span>{t("globalWorkers")}</span>
                <input type="number" min={1} max={32} className="w-24 rounded-lg border border-line bg-panel2 px-3 py-1" value={settings.global_workers} onChange={(e) => void patchSettings({ global_workers: Number(e.target.value) })} />
              </label>
              <label className="flex items-center gap-2">
                <input type="checkbox" checked={settings.verify_sha256} onChange={(e) => void patchSettings({ verify_sha256: e.target.checked })} />
                <span>{t("verifySha")}</span>
              </label>
            </div>
          )}
        </main>
      </div>
    </div>
  );
}

export default function App() {
  return (
    <AppProvider>
      <Shell />
    </AppProvider>
  );
}
