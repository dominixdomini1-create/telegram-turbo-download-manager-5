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
  kind: "saved" | "user" | "bot" | "group" | "channel" | string;
  username?: string | null;
  archived?: boolean;
  has_photo?: boolean;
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
  media_kind?: string;
  grouped_id?: number | null;
  caption?: string;
  thumbnail_data_url?: string | null;
}

export interface MediaPage {
  items: MediaItem[];
  next_offset_id?: number | null;
  has_more: boolean;
  scanned_messages: number;
}

export interface ResolvedLinkResult {
  chat: ChatSummary;
  message_id?: number | null;
  media_item?: MediaItem | null;
  album_items: MediaItem[];
}

export interface SessionVaultStatus {
  exists: boolean;
  backup_exists: boolean;
  v11_backup_exists: boolean;
  dpapi_protected: boolean;
  envelope_version?: number | null;
  session_format_version?: number | null;
  account_id?: number | null;
  created_unix?: number | null;
  last_restored_unix?: number | null;
  legacy_v11_format: boolean;
}

export interface AutoRestoreResult {
  state: LiveAuthState;
  restored: boolean;
  migrated_from_v11: boolean;
  recovered_from_backup: boolean;
  has_saved_credentials: boolean;
  saved_api_id?: number | null;
  vault_status: SessionVaultStatus;
  warning?: string | null;
  error?: string | null;
}

export interface SavedSessionDiagnostics {
  session_path: string;
  credentials_path: string;
  has_saved_credentials: boolean;
  saved_api_id?: number | null;
  vault_status: SessionVaultStatus;
}

export interface AccountMeta {
  api_id: number;
  account_id: number;
  first_name: string;
  username?: string | null;
  phone?: string | null;
  session_version: number;
  last_restored_at: number;
}

export interface FullSessionDiagnostics {
  app_data_dir: string;
  schema_version: number;
  account_meta?: AccountMeta | null;
  vault: SavedSessionDiagnostics;
}

export interface ExportFilter {
  min_id?: number | null;
  max_id?: number | null;
  since_unix?: number | null;
  until_unix?: number | null;
  media_types: string[];
  query?: string | null;
  exclude_extensions: string[];
  max_messages?: number | null;
  dry_run: boolean;
}

export interface ExportedMessage {
  id: number;
  date_unix: number;
  sender_id?: number | null;
  text: string;
  media_kind: string;
  filename?: string | null;
  mime_type?: string | null;
  size?: number | null;
  grouped_id?: number | null;
}

export interface ExportChatResult {
  chat_id: number;
  chat_title: string;
  exported_at_unix: number;
  dry_run: boolean;
  output_path?: string | null;
  scanned_messages: number;
  matched_messages: number;
  total_media_bytes: number;
  messages: ExportedMessage[];
}

export interface ExportedMember {
  id: number;
  first_name: string;
  last_name?: string | null;
  username?: string | null;
  is_bot: boolean;
  role: string;
}

export interface ExportMembersResult {
  chat_id: number;
  chat_title: string;
  exported_at_unix: number;
  dry_run: boolean;
  output_path?: string | null;
  total_members: number;
  members: ExportedMember[];
}

export interface UploadResult {
  chat_id: number;
  uploaded_files: number;
  total_bytes: number;
  sent_message_ids: number[];
  as_album: boolean;
}

export interface UploadProgressView {
  active: boolean;
  done_bytes: number;
  total_bytes: number;
  file_index: number;
  total_files: number;
  current_file: string;
}

export interface ForwardResult {
  source_chat_id: number;
  destination_chat_id: number;
  message_ids: number[];
  drop_author: boolean;
  dry_run: boolean;
  forwarded_count: number;
  preview_summary: string;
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
  organize_by_channel: boolean;
  download_photos: boolean;
  download_albums: boolean;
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
  upload_progress?: UploadProgressView | null;
  logs: string[];
}

export function isTauriRuntime(): boolean {
  if (typeof window === "undefined") return false;
  return "__TAURI_INTERNALS__" in window || "__TAURI__" in window;
}

export const tauriApi = {
  authStatus: () => invoke<LiveAuthState>("auth_status"),
  authAutoRestore: () => invoke<AutoRestoreResult>("auth_auto_restore"),
  authDiagnostics: () => invoke<FullSessionDiagnostics>("auth_diagnostics"),
  authRestore: (apiId: number, apiHash: string) =>
    invoke<LiveAuthState>("auth_restore", { apiId, apiHash }),
  authRequestCode: (apiId: number, apiHash: string, phone: string) =>
    invoke<LiveAuthState>("auth_request_code", { apiId, apiHash, phone }),
  authVerifyCode: (code: string) =>
    invoke<LiveAuthState>("auth_verify_code", { code }),
  authVerify2fa: (password: string) =>
    invoke<LiveAuthState>("auth_verify_2fa", { password }),
  authLogout: (wipeCredentials = false) =>
    invoke<void>("auth_logout", { wipeCredentials }),
  authDeleteAllData: () => invoke<void>("auth_delete_all_data"),

  listChats: (limit = 150, forceRefresh = false) =>
    invoke<ChatsResponse>("tg_list_chats", { limit, forceRefresh }),
  resolveLink: (linkOrUsername: string) =>
    invoke<ResolvedLinkResult>("tg_resolve_link", { linkOrUsername }),
  getChatAvatar: (chatId: number) =>
    invoke<string | null>("tg_get_chat_avatar", { chatId }),
  listMedia: (chatId: number, limit = 50, offsetId?: number | null) =>
    invoke<MediaPage>("tg_list_media", {
      chatId,
      limit,
      offsetId: offsetId ?? null,
    }),

  exportChatJson: (
    chatId: number,
    filter: ExportFilter,
    outputPath?: string | null
  ) =>
    invoke<ExportChatResult>("tg_export_chat_json", {
      chatId,
      filter,
      outputPath: outputPath ?? null,
    }),
  exportMembersJson: (
    chatId: number,
    limit = 500,
    dryRun = false,
    outputPath?: string | null
  ) =>
    invoke<ExportMembersResult>("tg_export_members_json", {
      chatId,
      limit,
      dryRun,
      outputPath: outputPath ?? null,
    }),
  uploadFiles: (
    chatId: number,
    filePaths: string[],
    caption = "",
    asAlbum = false
  ) =>
    invoke<UploadResult>("tg_upload_files", {
      chatId,
      filePaths,
      caption,
      asAlbum,
    }),
  forwardMessages: (
    sourceChatId: number,
    destinationChatId: number,
    messageIds: number[],
    dropAuthor = false,
    dryRun = false
  ) =>
    invoke<ForwardResult>("tg_forward_messages", {
      sourceChatId,
      destinationChatId,
      messageIds,
      dropAuthor,
      dryRun,
    }),

  enqueue: (chatId: number, messageId: number) =>
    invoke<string>("dl_enqueue", { chatId, messageId }),
  enqueueLink: (link: string, includeAlbum = true) =>
    invoke<string[]>("dl_enqueue_link", { link, includeAlbum }),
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
  pickFiles: async (): Promise<string[]> => {
    const res = await open({ directory: false, multiple: true });
    if (Array.isArray(res)) return res;
    if (typeof res === "string") return [res];
    return [];
  },
};
