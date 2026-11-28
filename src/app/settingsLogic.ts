import type { AppSettings, JobView, WorkerMode } from "./tauriBridge";

export const CHUNK_SIZE_256K = 262_144;
export const CHUNK_SIZE_512K = 524_288;
export const CHUNK_SIZE_1M = 1_048_576;

export const SUPPORTED_CHUNK_SIZES = [
  CHUNK_SIZE_256K,
  CHUNK_SIZE_512K,
  CHUNK_SIZE_1M,
] as const;

export interface ChunkSizeOption {
  bytes: number;
  label: string;
  exactBytesLabel: string;
  recommended?: boolean;
  key: "256k" | "512k" | "1m";
}

export const CHUNK_SIZE_OPTIONS: ChunkSizeOption[] = [
  {
    bytes: CHUNK_SIZE_256K,
    label: "256 KiB",
    exactBytesLabel: "262,144 B",
    key: "256k",
  },
  {
    bytes: CHUNK_SIZE_512K,
    label: "512 KiB",
    exactBytesLabel: "524,288 B",
    recommended: true,
    key: "512k",
  },
  {
    bytes: CHUNK_SIZE_1M,
    label: "1 MiB",
    exactBytesLabel: "1,048,576 B",
    key: "1m",
  },
];

export const DEFAULT_SETTINGS: AppSettings = {
  download_dir: "Downloads/TelegramTurbo",
  max_concurrent: 3,
  global_workers: 12,
  chunk_size_bytes: CHUNK_SIZE_512K,
  worker_mode: "adaptive",
  fixed_workers: 4,
  adaptive_min_workers: 1,
  adaptive_max_workers: 12,
  max_retries: 5,
  auto_resume: true,
  language: "ar",
  theme: "dark",
  notifications: true,
  verify_sha256: true,
  log_level: "info",
  perf_monitoring: true,
  organize_by_channel: false,
  download_photos: true,
  download_albums: true,
};

export function isSupportedChunkSize(bytes: number): boolean {
  return (SUPPORTED_CHUNK_SIZES as readonly number[]).includes(bytes);
}

export interface SettingsValidationError {
  field: keyof AppSettings;
  code: string;
}

export function validateSettings(s: AppSettings): SettingsValidationError[] {
  const errors: SettingsValidationError[] = [];
  const trimmedDir = (s.download_dir ?? "").trim();
  if (trimmedDir.length === 0) {
    errors.push({ field: "download_dir", code: "empty_download_dir" });
  } else if (
    trimmedDir.includes("\0") ||
    trimmedDir.split(/[\\/]+/).some((seg) => seg === "..")
  ) {
    errors.push({ field: "download_dir", code: "unsafe_download_dir" });
  }
  if (!Number.isInteger(s.max_concurrent) || s.max_concurrent < 1 || s.max_concurrent > 8) {
    errors.push({ field: "max_concurrent", code: "invalid_max_concurrent" });
  }
  if (!Number.isInteger(s.global_workers) || s.global_workers < 1 || s.global_workers > 32) {
    errors.push({ field: "global_workers", code: "invalid_global_workers" });
  }
  if (!isSupportedChunkSize(s.chunk_size_bytes)) {
    errors.push({ field: "chunk_size_bytes", code: "invalid_chunk_size" });
  }
  if (s.worker_mode !== "adaptive" && s.worker_mode !== "fixed") {
    errors.push({ field: "worker_mode", code: "invalid_worker_mode" });
  }
  if (!Number.isInteger(s.fixed_workers) || s.fixed_workers < 1 || s.fixed_workers > 32) {
    errors.push({ field: "fixed_workers", code: "invalid_fixed_workers" });
  }
  if (
    !Number.isInteger(s.adaptive_min_workers) ||
    s.adaptive_min_workers < 1 ||
    s.adaptive_min_workers > 32
  ) {
    errors.push({ field: "adaptive_min_workers", code: "invalid_adaptive_min" });
  }
  if (
    !Number.isInteger(s.adaptive_max_workers) ||
    s.adaptive_max_workers < 1 ||
    s.adaptive_max_workers > 32
  ) {
    errors.push({ field: "adaptive_max_workers", code: "invalid_adaptive_max" });
  }
  if (s.adaptive_min_workers > s.adaptive_max_workers) {
    errors.push({ field: "adaptive_min_workers", code: "min_gt_max" });
  }
  if (!Number.isInteger(s.max_retries) || s.max_retries < 0 || s.max_retries > 20) {
    errors.push({ field: "max_retries", code: "invalid_max_retries" });
  }
  if (s.language !== "ar" && s.language !== "en") {
    errors.push({ field: "language", code: "invalid_language" });
  }
  if (s.theme !== "dark" && s.theme !== "light") {
    errors.push({ field: "theme", code: "invalid_theme" });
  }
  if (!["error", "warn", "info", "debug"].includes(s.log_level)) {
    errors.push({ field: "log_level", code: "invalid_log_level" });
  }
  return errors;
}

const APP_SETTINGS_KEYS: readonly (keyof AppSettings)[] = [
  "download_dir",
  "max_concurrent",
  "global_workers",
  "chunk_size_bytes",
  "worker_mode",
  "fixed_workers",
  "adaptive_min_workers",
  "adaptive_max_workers",
  "max_retries",
  "auto_resume",
  "language",
  "theme",
  "notifications",
  "verify_sha256",
  "log_level",
  "perf_monitoring",
  "organize_by_channel",
  "download_photos",
  "download_albums",
] as const;

/**
 * Canonical value equality across all 19 AppSettings fields (key-order independent).
 * Prevents 750ms snapshot polling from causing spurious reference churn or draft resets.
 */
export function areSettingsEqual(a: AppSettings, b: AppSettings): boolean {
  if (a === b) return true;
  for (const key of APP_SETTINGS_KEYS) {
    if (a[key] !== b[key]) return false;
  }
  return true;
}

/**
 * 3-way field-by-field reconciliation when persisted settings update externally
 * (e.g., sidebar theme/language toggle or initial startup hydration):
 * - If a field has NOT been modified locally (`draft[k] === prevPersisted[k]`), adopt `nextPersisted[k]`.
 * - If a field WAS modified locally by the user, preserve `draft[k]` so unsaved edits never snap back.
 */
export function reconcileDraftWithPersisted(
  draft: AppSettings,
  prevPersisted: AppSettings,
  nextPersisted: AppSettings
): AppSettings {
  if (areSettingsEqual(prevPersisted, nextPersisted)) {
    return draft;
  }
  const merged: AppSettings = { ...draft };
  for (const key of APP_SETTINGS_KEYS) {
    if (draft[key] === prevPersisted[key]) {
      (merged as unknown as Record<string, unknown>)[key] = nextPersisted[key];
    }
  }
  return merged;
}

/**
 * Mirrors Rust `WorkerBudgetGate::rebalance` + `EngineConfig::per_job_worker_cap`
 * so the UI displays the exact effective worker ceiling per active file.
 */
export function computeWorkerAllocation(
  globalWorkers: number,
  activeFiles: number,
  workerMode: WorkerMode,
  fixedWorkers: number,
  adaptiveMaxWorkers: number
): number[] {
  const n = Math.max(0, Math.floor(activeFiles));
  if (n === 0) return [];
  const global = Math.min(32, Math.max(1, Math.floor(globalWorkers)));
  const perJobCap =
    workerMode === "fixed"
      ? Math.min(global, Math.max(1, Math.floor(fixedWorkers)))
      : Math.min(global, Math.max(1, Math.floor(adaptiveMaxWorkers)));

  const grants: number[] = [];
  if (global < n) {
    for (let i = 0; i < n; i += 1) {
      grants.push(i < global ? 1 : 0);
    }
    return grants;
  }
  const base = Math.floor(global / n);
  const rem = global % n;
  for (let i = 0; i < n; i += 1) {
    const share = base + (i < rem ? 1 : 0);
    grants.push(Math.min(share, perJobCap));
  }
  return grants;
}

export interface ParsedFloodWait {
  seconds: number;
  scope: "dialogs" | "media" | "auth" | "download" | "unknown";
  raw: string;
}

export function parseFloodWaitError(raw: string): ParsedFloodWait | null {
  if (!raw) return null;
  const structured = raw.match(/^FLOOD_WAIT:(\d+):([a-z_]+):([\s\S]*)$/i);
  if (structured) {
    const seconds = Number(structured[1]);
    const rawScope = structured[2].toLowerCase();
    const scope =
      rawScope === "dialogs" ||
      rawScope === "media" ||
      rawScope === "auth" ||
      rawScope === "download"
        ? rawScope
        : "unknown";
    if (Number.isFinite(seconds) && seconds > 0) {
      return { seconds, scope, raw: structured[3] || raw };
    }
  }
  const legacy = raw.match(/(?:FLOOD_WAIT_|SLOWMODE_WAIT_)(\d+)/i);
  if (legacy) {
    const seconds = Number(legacy[1]);
    if (Number.isFinite(seconds) && seconds > 0) {
      const scope = raw.includes("getDialogs")
        ? "dialogs"
        : raw.includes("getHistory") || raw.includes("getMessages")
          ? "media"
          : "unknown";
      return { seconds, scope, raw };
    }
  }
  if (/FLOOD_WAIT|SLOWMODE_WAIT/i.test(raw)) {
    const valMatch = raw.match(/\(value:\s*(\d+)\)/i);
    if (valMatch) {
      const seconds = Number(valMatch[1]);
      if (Number.isFinite(seconds) && seconds > 0) {
        const scope = raw.includes("getDialogs")
          ? "dialogs"
          : raw.includes("getHistory") || raw.includes("getMessages")
            ? "media"
            : "unknown";
        return { seconds, scope, raw };
      }
    }
  }
  return null;
}

export type FileCategory =
  | "video"
  | "audio"
  | "archive"
  | "document"
  | "image"
  | "software"
  | "other";

export function classifyFileType(filename: string, mimeType?: string): FileCategory {
  const mime = (mimeType || "").toLowerCase();
  const ext = filename.split(".").pop()?.toLowerCase() || "";
  if (mime.startsWith("video/") || ["mp4", "mkv", "mov", "avi", "webm", "m4v"].includes(ext)) {
    return "video";
  }
  if (mime.startsWith("audio/") || ["mp3", "flac", "wav", "ogg", "m4a", "opus"].includes(ext)) {
    return "audio";
  }
  if (mime.startsWith("image/") || ["png", "jpg", "jpeg", "webp", "gif", "svg"].includes(ext)) {
    return "image";
  }
  if (["zip", "rar", "7z", "tar", "gz", "xz", "bz2", "zst"].includes(ext) || mime.includes("zip") || mime.includes("compressed")) {
    return "archive";
  }
  if (["exe", "msi", "apk", "iso", "dmg", "deb", "rpm", "appimage"].includes(ext)) {
    return "software";
  }
  if (
    mime.includes("pdf") ||
    mime.includes("document") ||
    mime.includes("text/") ||
    ["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "epub", "csv"].includes(ext)
  ) {
    return "document";
  }
  return "other";
}

export type MediaDownloadButtonState =
  | { kind: "idle" }
  | { kind: "connecting" }
  | { kind: "queued"; jobId: string }
  | { kind: "downloading"; jobId: string; percent: number }
  | { kind: "paused"; jobId: string; percent: number }
  | { kind: "completed"; jobId: string }
  | { kind: "failed"; jobId: string; message: string }
  | { kind: "cancelled"; jobId: string };

export function getMediaDownloadState(
  jobs: JobView[],
  chatId: number,
  messageId: number,
  connectingKeys: ReadonlySet<string>
): MediaDownloadButtonState {
  const key = `${chatId}:${messageId}`;
  if (connectingKeys.has(key)) {
    return { kind: "connecting" };
  }
  // Prefer the latest active/non-cancelled job for this message
  const matching = jobs.filter((j) => j.chat_id === chatId && j.message_id === messageId);
  if (matching.length === 0) return { kind: "idle" };
  const job =
    matching.find((j) => j.status.status === "running" || j.status.status === "queued") ||
    matching.find((j) => j.status.status === "paused") ||
    matching[matching.length - 1];

  const pct =
    job.progress && job.progress.total_bytes > 0
      ? Math.min(100, Math.round((job.progress.done_bytes / job.progress.total_bytes) * 100))
      : 0;

  switch (job.status.status) {
    case "queued":
      return { kind: "queued", jobId: job.id };
    case "running":
      return { kind: "downloading", jobId: job.id, percent: pct };
    case "paused":
      return { kind: "paused", jobId: job.id, percent: pct };
    case "completed":
      return { kind: "completed", jobId: job.id };
    case "failed":
      return { kind: "failed", jobId: job.id, message: job.status.message };
    case "cancelled":
      return { kind: "cancelled", jobId: job.id };
  }
}

function clampInt(val: unknown, min: number, max: number, fallback: number): number {
  if (typeof val !== "number" || !Number.isFinite(val)) return fallback;
  return Math.min(max, Math.max(min, Math.trunc(val)));
}

export function normalizeSettings(partial?: Partial<AppSettings> | null): AppSettings {
  if (!partial) return { ...DEFAULT_SETTINGS };
  const rawDir =
    typeof partial.download_dir === "string" ? partial.download_dir.trim() : "";
  const safeDir =
    rawDir.length > 0 &&
    !rawDir.includes("\0") &&
    !rawDir.split(/[\\/]+/).some((seg) => seg === "..")
      ? rawDir
      : DEFAULT_SETTINGS.download_dir;
  const adaptiveMax = clampInt(
    partial.adaptive_max_workers,
    1,
    32,
    DEFAULT_SETTINGS.adaptive_max_workers
  );
  const adaptiveMin = Math.min(
    adaptiveMax,
    clampInt(partial.adaptive_min_workers, 1, 32, DEFAULT_SETTINGS.adaptive_min_workers)
  );
  return {
    download_dir: safeDir,
    max_concurrent: clampInt(partial.max_concurrent, 1, 8, DEFAULT_SETTINGS.max_concurrent),
    global_workers: clampInt(partial.global_workers, 1, 32, DEFAULT_SETTINGS.global_workers),
    chunk_size_bytes: isSupportedChunkSize(partial.chunk_size_bytes ?? -1)
      ? (partial.chunk_size_bytes as number)
      : DEFAULT_SETTINGS.chunk_size_bytes,
    worker_mode: partial.worker_mode === "fixed" ? "fixed" : "adaptive",
    fixed_workers: clampInt(partial.fixed_workers, 1, 32, DEFAULT_SETTINGS.fixed_workers),
    adaptive_min_workers: adaptiveMin,
    adaptive_max_workers: adaptiveMax,
    max_retries: clampInt(partial.max_retries, 0, 20, DEFAULT_SETTINGS.max_retries),
    auto_resume:
      typeof partial.auto_resume === "boolean"
        ? partial.auto_resume
        : DEFAULT_SETTINGS.auto_resume,
    language: partial.language === "en" ? "en" : "ar",
    theme: partial.theme === "light" ? "light" : "dark",
    notifications:
      typeof partial.notifications === "boolean"
        ? partial.notifications
        : DEFAULT_SETTINGS.notifications,
    verify_sha256:
      typeof partial.verify_sha256 === "boolean"
        ? partial.verify_sha256
        : DEFAULT_SETTINGS.verify_sha256,
    log_level:
      partial.log_level === "error" ||
      partial.log_level === "warn" ||
      partial.log_level === "info" ||
      partial.log_level === "debug"
        ? partial.log_level
        : DEFAULT_SETTINGS.log_level,
    perf_monitoring:
      typeof partial.perf_monitoring === "boolean"
        ? partial.perf_monitoring
        : DEFAULT_SETTINGS.perf_monitoring,
    organize_by_channel:
      typeof partial.organize_by_channel === "boolean"
        ? partial.organize_by_channel
        : DEFAULT_SETTINGS.organize_by_channel,
    download_photos:
      typeof partial.download_photos === "boolean"
        ? partial.download_photos
        : DEFAULT_SETTINGS.download_photos,
    download_albums:
      typeof partial.download_albums === "boolean"
        ? partial.download_albums
        : DEFAULT_SETTINGS.download_albums,
  };
}

export interface ParsedTelegramLinkInput {
  kind: "username" | "public_message" | "private_message";
  username?: string;
  channelId?: number;
  messageId?: number;
  hasMessage: boolean;
}

/**
 * Pure frontend mirror of Rust `engine::links::parse_telegram_target` for immediate
 * UI validation and button state hints (open channel vs direct message download).
 */
export function parseTelegramLinkInput(raw: string): ParsedTelegramLinkInput | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  if (trimmed.startsWith("@")) {
    const u = trimmed.slice(1).trim();
    if (/^[a-zA-Z0-9_]{3,64}$/.test(u)) {
      return { kind: "username", username: u, hasMessage: false };
    }
    return null;
  }

  let rest = trimmed
    .replace(/^https?:\/\//i, "")
    .replace(/^www\./i, "");

  if (rest.toLowerCase().startsWith("t.me/")) {
    rest = rest.slice(5);
  } else if (rest.toLowerCase().startsWith("telegram.me/")) {
    rest = rest.slice(12);
  } else if (rest.toLowerCase().startsWith("telegram.dog/")) {
    rest = rest.slice(13);
  } else {
    if (/^[a-zA-Z0-9_]{3,64}$/.test(rest)) {
      return { kind: "username", username: rest, hasMessage: false };
    }
    return null;
  }

  const clean = rest.split(/[?#]/)[0];
  const parts = clean.split("/").filter(Boolean);
  if (parts.length === 0) return null;

  if (parts[0] === "c") {
    const channelId = Number(parts[1]);
    if (!Number.isInteger(channelId) || channelId <= 0) return null;
    const rawMsg = parts.length >= 4 ? parts[3] : parts[2];
    const msgId = Number(rawMsg);
    if (!Number.isInteger(msgId) || msgId <= 0) return null;
    return {
      kind: "private_message",
      channelId,
      messageId: msgId,
      hasMessage: true,
    };
  }

  const normalized = parts[0] === "s" ? parts.slice(1) : parts;
  if (normalized.length === 0) return null;
  const username = normalized[0];
  if (!/^[a-zA-Z0-9_]{3,64}$/.test(username)) return null;

  if (normalized.length >= 2) {
    const last = normalized[normalized.length - 1];
    const msgId = Number(last);
    if (Number.isInteger(msgId) && msgId > 0) {
      return {
        kind: "public_message",
        username,
        messageId: msgId,
        hasMessage: true,
      };
    }
  }
  return { kind: "username", username, hasMessage: false };
}
