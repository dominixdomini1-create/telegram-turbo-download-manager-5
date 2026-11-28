import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

export interface TelegramAccountInfo {
  id: number;
  first_name: string;
  username?: string | null;
  phone?: string | null;
}

export type LiveAuthState =
  | { step: "disconnected" }
  | { step: "awaiting_code"; phone: string }
  | { step: "awaiting_password"; hint: string }
  | { step: "ready"; account: TelegramAccountInfo };

export interface ChatSummary {
  id: number;
  title: string;
  kind: "user" | "group" | "channel" | string;
  username?: string | null;
}

export interface ChatsResponse {
  chats: ChatSummary[];
  from_cache: boolean;
  cached_at_unix?: number | null;
  flood_wait_remaining_secs?: number | null;
  warning?: string | null;
}

export interface MediaItem {
  chat_id: number;
  message_id: number;
  filename: string;
  size: number;
  mime_type: string;
  date_unix: number;
  dc_id?: number | null;
}

export interface MediaPage {
  items: MediaItem[];
  next_offset_id?: number | null;
  has_more: boolean;
  scanned_messages: number;
}

export type JobStatus =
  | { status: "queued" }
  | { status: "running" }
  | { status: "paused" }
  | { status: "completed"; path: string; avg_bps: number; peak_bps: number }
  | { status: "failed"; code: string; message: string }
  | { status: "cancelled" };

export interface Progress {
  state?: string | null;
  total_bytes: number;
  done_bytes: number;
  instant_bps: number;
  avg_bps: number;
  peak_bps: number;
  eta_secs?: number | null;
  workers_target: number;
  workers_active: number;
  chunks_total: number;
  chunks_done: number;
  chunks_failed: number;
  chunks_corrupted: number;
  flood_wait_remaining_secs?: number | null;
  dc: number;
  requests: number;
  retries: number;
  failures: number;
  chunk_size: number;
  avg_latency_ms: number;
}

export interface JobView {
  id: string;
  chat_id: number;
  message_id: number;
  filename: string;
  dest_path: string;
  size_bytes: number;
  chunk_size: number;
  worker_grant: number;
  status: JobStatus;
  progress?: Progress | null;
}

export interface HistoryRecord {
  id: string;
  filename: string;
  dest_path: string;
  size_bytes: number;
  sha256?: string | null;
  avg_speed_bps: number;
  completed_at: number;
}

export type WorkerMode = "adaptive" | "fixed";
export type LogLevel = "error" | "warn" | "info" | "debug";

export interface AppSettings {
  download_dir: string;
  max_concurrent: number;
  global_workers: number;
  chunk_size_bytes: number;
  worker_mode: WorkerMode;
  fixed_workers: number;
  adaptive_min_workers: number;
  adaptive_max_workers: number;
  max_retries: number;
  auto_resume: boolean;
  language: "ar" | "en";
  theme: "dark" | "light";
  notifications: boolean;
  verify_sha256: boolean;
  log_level: LogLevel;
  perf_monitoring: boolean;
}

export interface EngineSnapshot {
  jobs: JobView[];
  history: HistoryRecord[];
  settings: AppSettings;
  total_speed_bps: number;
  active_jobs: number;
  queued_jobs: number;
  active_workers: number;
  global_workers_budget: number;
  total_downloaded_bytes: number;
  total_requests: number;
  total_retries: number;
  total_failures: number;
  avg_latency_ms: number;
  dialog_flood_wait_secs?: number | null;
  peak_running: number;
  logs: string[];
}

export function isTauriRuntime(): boolean {
  if (typeof window === "undefined") return false;
  return "__TAURI_INTERNALS__" in window || "__TAURI__" in window;
}

export const tauriApi = {
  authStatus: () => invoke<LiveAuthState>("auth_status"),
  authRestore: (apiId: number, apiHash: string) =>
    invoke<LiveAuthState>("auth_restore", { apiId, apiHash }),
  authRequestCode: (apiId: number, apiHash: string, phone: string) =>
    invoke<LiveAuthState>("auth_request_code", { apiId, apiHash, phone }),
  authVerifyCode: (code: string) =>
    invoke<LiveAuthState>("auth_verify_code", { code }),
  authVerify2fa: (password: string) =>
    invoke<LiveAuthState>("auth_verify_2fa", { password }),
  authLogout: () => invoke<void>("auth_logout"),

  listChats: (limit = 100, forceRefresh = false) =>
    invoke<ChatsResponse>("tg_list_chats", { limit, forceRefresh }),
  listMedia: (chatId: number, limit = 50, offsetId?: number | null) =>
    invoke<MediaPage>("tg_list_media", {
      chatId,
      limit,
      offsetId: offsetId ?? null,
    }),

  enqueue: (chatId: number, messageId: number) =>
    invoke<string>("dl_enqueue", { chatId, messageId }),
  restorePending: () => invoke<number>("dl_restore_pending"),
  pause: (id: string) => invoke<void>("dl_pause", { id }),
  resume: (id: string) => invoke<boolean>("dl_resume", { id }),
  pauseAll: () => invoke<number>("dl_pause_all"),
  resumeAll: () => invoke<number>("dl_resume_all"),
  cancelAll: () => invoke<number>("dl_cancel_all"),
  cancel: (id: string) => invoke<void>("dl_cancel", { id }),
  remove: (id: string) => invoke<boolean>("dl_remove", { id }),
  clearHistory: () => invoke<number>("dl_clear_history"),
  snapshot: () => invoke<EngineSnapshot>("dl_snapshot"),

  getSettings: () => invoke<AppSettings>("get_settings"),
  updateSettings: (settings: AppSettings) =>
    invoke<AppSettings>("update_settings", { settings }),
  openFolder: (path: string) => invoke<void>("sys_open_folder", { path }),

  pickDirectory: async (): Promise<string | null> => {
    const res = await open({ directory: true, multiple: false });
    return typeof res === "string" ? res : null;
  },
};
