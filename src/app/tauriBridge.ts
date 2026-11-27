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
  kind: string;
  username?: string | null;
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

/** Exact 1:1 mirror of `turbo_engine::Progress` (F-006 fixed). */
export interface JobProgress {
  state?: "running" | "paused" | "cancelled" | "aborted" | null;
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
}

export type JobStatus =
  | { status: "queued" }
  | { status: "running" }
  | { status: "paused" }
  | { status: "completed"; path: string; avg_bps: number; peak_bps: number }
  | { status: "failed"; code: string; message: string }
  | { status: "cancelled" };

export interface JobView {
  id: string;
  filename: string;
  dest_path: string;
  size_bytes: number;
  status: JobStatus;
  progress?: JobProgress | null;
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

export interface AppSettings {
  download_dir: string;
  max_concurrent: number;
  global_workers: number;
  language: "ar" | "en";
  theme: "dark" | "light";
  notifications: boolean;
  verify_sha256: boolean;
}

export interface EngineSnapshot {
  jobs: JobView[];
  history: HistoryRecord[];
  settings: AppSettings;
  total_speed_bps: number;
  active_jobs: number;
  peak_running: number;
  logs: string[];
}

export const tauriApi = {
  authStatus: () => invoke<LiveAuthState>("auth_status"),
  authRestore: (apiId: number, apiHash: string) =>
    invoke<LiveAuthState>("auth_restore", { apiId, apiHash }),
  authRequestCode: (apiId: number, apiHash: string, phone: string) =>
    invoke<LiveAuthState>("auth_request_code", { apiId, apiHash, phone }),
  authVerifyCode: (code: string) => invoke<LiveAuthState>("auth_verify_code", { code }),
  authVerify2fa: (password: string) => invoke<LiveAuthState>("auth_verify_2fa", { password }),
  authLogout: () => invoke<void>("auth_logout"),
  listChats: (limit = 80) => invoke<ChatSummary[]>("tg_list_chats", { limit }),
  listMedia: (chatId: number, limit = 80) => invoke<MediaItem[]>("tg_list_media", { chatId, limit }),
  enqueue: (chatId: number, messageId: number) =>
    invoke<string>("dl_enqueue", { chatId, messageId }),
  restorePending: () => invoke<number>("dl_restore_pending"),
  pause: (id: string) => invoke<void>("dl_pause", { id }),
  resume: (id: string) => invoke<boolean>("dl_resume", { id }),
  cancel: (id: string) => invoke<void>("dl_cancel", { id }),
  remove: (id: string) => invoke<boolean>("dl_remove", { id }),
  snapshot: () => invoke<EngineSnapshot>("dl_snapshot"),
  getSettings: () => invoke<AppSettings>("get_settings"),
  updateSettings: (settings: AppSettings) => invoke<AppSettings>("update_settings", { settings }),
  pickFolder: async (): Promise<string | null> => {
    const res = await open({ directory: true, multiple: false });
    return typeof res === "string" ? res : null;
  },
};
