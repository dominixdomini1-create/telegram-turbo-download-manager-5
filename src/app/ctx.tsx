import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { DICTS, type Dict, type Lang } from "./i18n";
import { tauriApi, type EngineSnapshot, type LiveAuthState } from "./tauriBridge";

interface Ctx {
  snap: EngineSnapshot | null;
  auth: LiveAuthState;
  setAuth: (a: LiveAuthState) => void;
  refresh: () => Promise<void>;
  lang: Lang;
  t: (k: keyof Dict) => string;
}

const C = createContext<Ctx | null>(null);
export const useApp = () => {
  const c = useContext(C);
  if (!c) throw new Error("AppProvider missing");
  return c;
};

export function AppProvider({ children }: { children: ReactNode }) {
  const [snap, setSnap] = useState<EngineSnapshot | null>(null);
  const [auth, setAuth] = useState<LiveAuthState>({ step: "disconnected" });

  const refresh = useCallback(async () => {
    try {
      const [s, a] = await Promise.all([tauriApi.snapshot(), tauriApi.authStatus()]);
      setSnap(s);
      setAuth(a);
    } catch {
      // Running outside Tauri preview
    }
  }, []);

  useEffect(() => {
    void refresh();
    const id = setInterval(() => void refresh(), 400);
    return () => clearInterval(id);
  }, [refresh]);

  const lang: Lang = snap?.settings.language ?? "ar";
  const theme = snap?.settings.theme ?? "dark";

  useEffect(() => {
    const root = document.documentElement;
    root.classList.toggle("dark", theme === "dark");
    root.lang = lang;
    root.dir = lang === "ar" ? "rtl" : "ltr";
    document.title = DICTS[lang].appName;
  }, [lang, theme]);

  const t = useCallback((k: keyof Dict) => DICTS[lang][k] ?? DICTS.en[k], [lang]);
  const value = useMemo(() => ({ snap, auth, setAuth, refresh, lang, t }), [snap, auth, refresh, lang, t]);
  return <C.Provider value={value}>{children}</C.Provider>;
}
