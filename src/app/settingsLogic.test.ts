import test from "node:test";
import assert from "node:assert/strict";
import {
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
  validateSettings,
} from "./settingsLogic";
import { dict } from "./i18n";
import type { JobView } from "./tauriBridge";

test("supported chunk sizes match Telegram MTProto constraints", () => {
  assert.equal(isSupportedChunkSize(CHUNK_SIZE_256K), true);
  assert.equal(isSupportedChunkSize(CHUNK_SIZE_512K), true);
  assert.equal(isSupportedChunkSize(CHUNK_SIZE_1M), true);
  assert.equal(isSupportedChunkSize(131_072), false);
  assert.equal(isSupportedChunkSize(786_432), false);
  assert.equal(isSupportedChunkSize(2_097_152), false);
});

test("validateSettings accepts defaults and rejects out-of-range fields", () => {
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

test("classifyFileType and normalizeSettings handle partial V10 settings cleanly", () => {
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
