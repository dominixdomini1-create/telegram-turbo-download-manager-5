import test from "node:test";
import assert from "node:assert/strict";
import {
  areSettingsEqual,
  CHUNK_SIZE_1M,
  CHUNK_SIZE_256K,
  CHUNK_SIZE_512K,
  classifyFileType,
  computeWorkerAllocation,
  DEFAULT_SETTINGS,
  getMediaDownloadState,
  isSupportedChunkSize,
  normalizeSettings,
  parseFloodWaitError,
  parseTelegramLinkInput,
  reconcileDraftWithPersisted,
  validateSettings,
} from "./settingsLogic";
import { dict } from "./i18n";
import type { AppSettings, JobView } from "./tauriBridge";

test("supported chunk sizes match Telegram MTProto constraints", () => {
  assert.equal(isSupportedChunkSize(CHUNK_SIZE_256K), true);
  assert.equal(isSupportedChunkSize(CHUNK_SIZE_512K), true);
  assert.equal(isSupportedChunkSize(CHUNK_SIZE_1M), true);
  assert.equal(isSupportedChunkSize(131_072), false);
  assert.equal(isSupportedChunkSize(786_432), false);
  assert.equal(isSupportedChunkSize(2_097_152), false);
});

test("validateSettings accepts defaults and rejects out-of-range or unsafe fields", () => {
  assert.deepEqual(validateSettings(DEFAULT_SETTINGS), []);

  const bad = validateSettings({
    ...DEFAULT_SETTINGS,
    download_dir: "   ",
    max_concurrent: 9,
    global_workers: 40,
    chunk_size_bytes: 12345,
    adaptive_min_workers: 8,
    adaptive_max_workers: 4,
    max_retries: 25,
  });
  const codes = new Set(bad.map((e) => e.code));
  assert.ok(codes.has("empty_download_dir"));
  assert.ok(codes.has("invalid_max_concurrent"));
  assert.ok(codes.has("invalid_global_workers"));
  assert.ok(codes.has("invalid_chunk_size"));
  assert.ok(codes.has("min_gt_max"));
  assert.ok(codes.has("invalid_max_retries"));

  const traversal = validateSettings({
    ...DEFAULT_SETTINGS,
    download_dir: "C:\\Downloads\\..\\Windows\\System32",
  });
  assert.deepEqual(traversal, [{ field: "download_dir", code: "unsafe_download_dir" }]);
});

test("areSettingsEqual compares all 19 fields by value regardless of object reference or key order", () => {
  const a: AppSettings = { ...DEFAULT_SETTINGS };
  const b: AppSettings = {
    download_albums: DEFAULT_SETTINGS.download_albums,
    download_photos: DEFAULT_SETTINGS.download_photos,
    organize_by_channel: DEFAULT_SETTINGS.organize_by_channel,
    perf_monitoring: DEFAULT_SETTINGS.perf_monitoring,
    log_level: DEFAULT_SETTINGS.log_level,
    verify_sha256: DEFAULT_SETTINGS.verify_sha256,
    notifications: DEFAULT_SETTINGS.notifications,
    theme: DEFAULT_SETTINGS.theme,
    language: DEFAULT_SETTINGS.language,
    auto_resume: DEFAULT_SETTINGS.auto_resume,
    max_retries: DEFAULT_SETTINGS.max_retries,
    adaptive_max_workers: DEFAULT_SETTINGS.adaptive_max_workers,
    adaptive_min_workers: DEFAULT_SETTINGS.adaptive_min_workers,
    fixed_workers: DEFAULT_SETTINGS.fixed_workers,
    worker_mode: DEFAULT_SETTINGS.worker_mode,
    chunk_size_bytes: DEFAULT_SETTINGS.chunk_size_bytes,
    global_workers: DEFAULT_SETTINGS.global_workers,
    max_concurrent: DEFAULT_SETTINGS.max_concurrent,
    download_dir: DEFAULT_SETTINGS.download_dir,
  };
  assert.equal(areSettingsEqual(a, b), true);
  assert.equal(areSettingsEqual(a, { ...b, chunk_size_bytes: CHUNK_SIZE_1M }), false);
  assert.equal(areSettingsEqual(a, { ...b, organize_by_channel: true }), false);
  assert.equal(areSettingsEqual(a, { ...b, log_level: "debug" }), false);
});

test("reconcileDraftWithPersisted prevents 750ms polling snap-back and preserves dirty fields across external toggles", () => {
  const persisted: AppSettings = { ...DEFAULT_SETTINGS };
  const userDraft: AppSettings = {
    ...DEFAULT_SETTINGS,
    chunk_size_bytes: CHUNK_SIZE_1M,
    global_workers: 20,
    worker_mode: "fixed",
    fixed_workers: 6,
    auto_resume: false,
  };

  // Identical 750ms poll returning a fresh object reference must leave draft untouched
  const afterPoll = reconcileDraftWithPersisted(userDraft, persisted, { ...persisted });
  assert.equal(afterPoll, userDraft);
  assert.equal(afterPoll.chunk_size_bytes, CHUNK_SIZE_1M);
  assert.equal(afterPoll.global_workers, 20);
  assert.equal(afterPoll.auto_resume, false);

  // External sidebar theme & language toggle updates only untouched fields while keeping dirty fields intact
  const externalToggle: AppSettings = {
    ...persisted,
    theme: "light",
    language: "en",
  };
  const afterToggle = reconcileDraftWithPersisted(userDraft, persisted, externalToggle);
  assert.equal(afterToggle.theme, "light");
  assert.equal(afterToggle.language, "en");
  assert.equal(afterToggle.chunk_size_bytes, CHUNK_SIZE_1M);
  assert.equal(afterToggle.global_workers, 20);
  assert.equal(afterToggle.worker_mode, "fixed");
  assert.equal(afterToggle.fixed_workers, 6);
  assert.equal(afterToggle.auto_resume, false);

  // Startup hydration on clean draft adopts all loaded non-default persisted settings
  const loadedAtStartup: AppSettings = {
    download_dir: "D:\\TelegramArchive",
    max_concurrent: 5,
    global_workers: 16,
    chunk_size_bytes: CHUNK_SIZE_1M,
    worker_mode: "fixed",
    fixed_workers: 6,
    adaptive_min_workers: 2,
    adaptive_max_workers: 10,
    max_retries: 8,
    auto_resume: false,
    language: "en",
    theme: "light",
    notifications: false,
    verify_sha256: false,
    log_level: "debug",
    perf_monitoring: false,
    organize_by_channel: true,
    download_photos: false,
    download_albums: false,
  };
  const afterHydration = reconcileDraftWithPersisted(
    { ...DEFAULT_SETTINGS },
    DEFAULT_SETTINGS,
    loadedAtStartup
  );
  assert.equal(areSettingsEqual(afterHydration, loadedAtStartup), true);
});

test("computeWorkerAllocation mirrors Rust WorkerBudgetGate for adaptive and fixed modes", () => {
  // Adaptive with global=12, max=12: 1->12, 2->6/6, 3->4/4/4
  assert.deepEqual(computeWorkerAllocation(12, 1, "adaptive", 4, 12), [12]);
  assert.deepEqual(computeWorkerAllocation(12, 2, "adaptive", 4, 12), [6, 6]);
  assert.deepEqual(computeWorkerAllocation(12, 3, "adaptive", 4, 12), [4, 4, 4]);

  // Fixed mode caps each file at fixedWorkers while respecting global budget
  assert.deepEqual(computeWorkerAllocation(12, 1, "fixed", 4, 12), [4]);
  assert.deepEqual(computeWorkerAllocation(12, 2, "fixed", 4, 12), [4, 4]);
  assert.deepEqual(computeWorkerAllocation(12, 3, "fixed", 4, 12), [4, 4, 4]);
  assert.deepEqual(computeWorkerAllocation(12, 4, "fixed", 4, 12), [3, 3, 3, 3]);

  // Budget smaller than active files parks excess files cleanly at 0
  assert.deepEqual(computeWorkerAllocation(2, 3, "adaptive", 4, 12), [1, 1, 0]);
});

test("parseFloodWaitError parses structured, legacy, and grammers (value: N) formats", () => {
  assert.deepEqual(
    parseFloodWaitError(
      "FLOOD_WAIT:30:dialogs:RPC error 420: FLOOD_WAIT caused by messages.getDialogs (value: 30)"
    ),
    {
      seconds: 30,
      scope: "dialogs",
      raw: "RPC error 420: FLOOD_WAIT caused by messages.getDialogs (value: 30)",
    }
  );

  const rawGrammers = parseFloodWaitError(
    "Failed to load media: RPC error 420: FLOOD_WAIT caused by messages.getDialogs (value: 30)"
  );
  assert.equal(rawGrammers?.seconds, 30);
  assert.equal(rawGrammers?.scope, "dialogs");

  const legacy = parseFloodWaitError("FLOOD_WAIT_45 on upload.getFile");
  assert.equal(legacy?.seconds, 45);

  assert.equal(parseFloodWaitError("Network timeout while reading socket"), null);
});

test("getMediaDownloadState maps real job states and connecting lock accurately", () => {
  const sampleJob: JobView = {
    id: "j1",
    chat_id: 1001,
    message_id: 42,
    filename: "archive.zip",
    dest_path: "/tmp/archive.zip",
    size_bytes: 1000,
    chunk_size: CHUNK_SIZE_512K,
    worker_grant: 4,
    status: { status: "running" },
    progress: {
      total_bytes: 1000,
      done_bytes: 450,
      instant_bps: 100,
      avg_bps: 100,
      peak_bps: 100,
      workers_target: 4,
      workers_active: 4,
      chunks_total: 2,
      chunks_done: 1,
      chunks_failed: 0,
      chunks_corrupted: 0,
      dc: 2,
      requests: 1,
      retries: 0,
      failures: 0,
      chunk_size: CHUNK_SIZE_512K,
      avg_latency_ms: 42,
    },
  };

  assert.deepEqual(getMediaDownloadState([], 1001, 42, new Set(["1001:42"])), {
    kind: "connecting",
  });
  assert.deepEqual(getMediaDownloadState([], 1001, 42, new Set()), {
    kind: "idle",
  });
  assert.deepEqual(getMediaDownloadState([sampleJob], 1001, 42, new Set()), {
    kind: "downloading",
    jobId: "j1",
    percent: 45,
  });
  assert.deepEqual(
    getMediaDownloadState(
      [{ ...sampleJob, status: { status: "paused" } }],
      1001,
      42,
      new Set()
    ),
    { kind: "paused", jobId: "j1", percent: 45 }
  );
  assert.deepEqual(
    getMediaDownloadState(
      [{ ...sampleJob, status: { status: "failed", code: "disk_full", message: "No space" } }],
      1001,
      42,
      new Set()
    ),
    { kind: "failed", jobId: "j1", message: "No space" }
  );
});

test("classifyFileType and normalizeSettings handle partial V10 and out-of-range settings cleanly", () => {
  assert.equal(classifyFileType("movie.mkv", "video/x-matroska"), "video");
  assert.equal(classifyFileType("backup.tar.gz"), "archive");
  assert.equal(classifyFileType("track.flac"), "audio");
  assert.equal(classifyFileType("installer.msi"), "software");
  assert.equal(classifyFileType("manual.pdf"), "document");

  // Upgrading a V10 settings object with missing V11 fields fills safe defaults
  const migrated = normalizeSettings({
    download_dir: "C:\\Downloads\\TelegramTurbo",
    max_concurrent: 3,
    global_workers: 12,
    language: "ar",
    theme: "dark",
    notifications: true,
    verify_sha256: true,
  });
  assert.equal(migrated.chunk_size_bytes, CHUNK_SIZE_512K);
  assert.equal(migrated.worker_mode, "adaptive");
  assert.equal(migrated.auto_resume, true);
  assert.equal(migrated.organize_by_channel, false);
  assert.equal(migrated.download_photos, true);
  assert.equal(migrated.download_albums, true);

  // Out-of-range or unsafe legacy values are clamped/sanitized safely
  const sanitized = normalizeSettings({
    download_dir: "C:\\bad\\..\\path",
    max_concurrent: 99,
    global_workers: 0,
    chunk_size_bytes: 999,
    adaptive_min_workers: 10,
    adaptive_max_workers: 4,
    max_retries: -3,
  });
  assert.equal(sanitized.download_dir, DEFAULT_SETTINGS.download_dir);
  assert.equal(sanitized.max_concurrent, 8);
  assert.equal(sanitized.global_workers, 1);
  assert.equal(sanitized.chunk_size_bytes, CHUNK_SIZE_512K);
  assert.equal(sanitized.adaptive_max_workers, 4);
  assert.equal(sanitized.adaptive_min_workers, 4);
  assert.equal(sanitized.max_retries, 0);
  assert.deepEqual(validateSettings(sanitized), []);
});

test("parseTelegramLinkInput parses @username, public, and private t.me links accurately", () => {
  assert.deepEqual(parseTelegramLinkInput("@durov"), {
    kind: "username",
    username: "durov",
    hasMessage: false,
  });
  assert.deepEqual(parseTelegramLinkInput("https://t.me/s/my_channel/482?single"), {
    kind: "public_message",
    username: "my_channel",
    messageId: 482,
    hasMessage: true,
  });
  assert.deepEqual(parseTelegramLinkInput("https://t.me/c/1987654321/99"), {
    kind: "private_message",
    channelId: 1987654321,
    messageId: 99,
    hasMessage: true,
  });
  assert.deepEqual(parseTelegramLinkInput("t.me/c/1987654321/7/204"), {
    kind: "private_message",
    channelId: 1987654321,
    messageId: 204,
    hasMessage: true,
  });
  assert.equal(parseTelegramLinkInput("https://example.com/not-telegram"), null);
});

test("Arabic and English i18n dictionaries have 100% key parity and exact V12 restore messages", () => {
  const arKeys = Object.keys(dict.ar).sort();
  const enKeys = Object.keys(dict.en).sort();
  assert.deepEqual(arKeys, enKeys);
  for (const key of arKeys) {
    const k = key as keyof typeof dict.ar;
    assert.ok(dict.ar[k].trim().length > 0, `Empty Arabic translation for ${key}`);
    assert.ok(dict.en[k].trim().length > 0, `Empty English translation for ${key}`);
  }
  assert.equal(dict.ar.authSessionRestored, "تم استعادة جلسة Telegram بنجاح.");
  assert.equal(dict.en.authSessionRestored, "Telegram session restored successfully.");
  assert.equal(dict.ar.versionTag, "V12");
  assert.equal(dict.en.versionTag, "V12");
});
