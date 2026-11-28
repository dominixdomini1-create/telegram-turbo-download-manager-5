# Changelog — Telegram Turbo Download Manager V10 RC → V11 Development Branch

## Overview
V11 upgrades the verified V10 Release Candidate into a production-polished desktop Telegram download manager without replacing or weakening the native Rust MTProto download engine, DPAPI session vault, SQLite WAL persistence, or FloodWait safety guarantees.

---

## 1. Rust Download Engine (`engine/`)
- **Configurable Chunk Size (`engine/src/chunk.rs`, `engine/src/engine.rs`, `engine/src/queue.rs`):**
  - Added canonical MTProto-aligned chunk size constants: `CHUNK_SIZE_256K` (`262_144` B), `CHUNK_SIZE_512K` (`524_288` B default), `CHUNK_SIZE_1M` (`1_048_576` B), `SUPPORTED_CHUNK_SIZES`, and `is_supported_chunk_size()`.
  - Preserved strict 4 KiB (`4096`) alignment, exact final-chunk sizing, and 10 GiB+ multi-chunk planning coverage.
  - Enforced explicit `EngineError::Manifest` rejection in `DownloadEngine::prepare()` when attempting to resume an existing `.manifest` for the same `source_id` + `file_size` with a mismatched `chunk_size`, guaranteeing byte-range integrity.
  - Captured immutable per-job `chunk_size` at queue admission (`add_with_chunk_size`, `add_paused_with_chunk_size`) so changing global settings applies only to new tasks while paused/resumed tasks retain their original chunk size.
- **Worker Mode & Per-Job Worker Caps (`engine/src/engine.rs`, `engine/src/queue.rs`):**
  - Added `EngineConfig.per_job_worker_cap: Option<usize>` (default `None`) so V11 desktop `Fixed` and `Adaptive Max Workers` caps are strictly enforced within each job's fair share of the global worker budget while preserving 100% compatibility with V10 dynamic-budget queue behavior.
  - Added live `DownloadQueue::update_engine_config()`, `global_workers_budget()`, `max_concurrent_limit()`, `job_chunk_size()`, and `worker_grant()`.
- **Expanded Real Telemetry (`engine/src/engine.rs`):**
  - Extended `Progress` with `chunk_size: u64` and `avg_latency_ms: f64` derived from actual chunk fetch timings.
- **Telegram Dialog Caching & FloodWait Resilience (`engine/src/telegram.rs`):**
  - Added generic `DialogCache<P>` with in-memory peer cache (`HashMap<i64, Chat>`), 5-minute TTL, single-flight `refresh_lock` deduplication, and `FloodWait` cooldown tracking that preserves cached dialogs instead of wiping chat lists.
  - Updated `parse_flood_wait()` and `parse_file_migrate()` to parse both legacy `FLOOD_WAIT_<N>` / `FILE_MIGRATE_<N>` and `grammers-client 0.7` `(value: <N>)` RPC error formats.
  - Added `ChatsResponse` and `MediaPage` with real `MessageIter::offset_id` cursor pagination (`next_offset_id`, `has_more`).

---

## 2. Tauri Desktop Backend & Persistence (`src-tauri/src/`)
- **Settings & Schema Migration (`src-tauri/src/db.rs`):**
  - Expanded `AppSettings` with backwards-compatible `#[serde(default)]` defaults: `chunk_size_bytes`, `worker_mode` (`adaptive` | `fixed`), `fixed_workers`, `adaptive_min_workers`, `adaptive_max_workers`, `max_retries`, `auto_resume`, `log_level`, and `perf_monitoring`.
  - Added non-destructive `PRAGMA table_info(tasks)` migration to append `chunk_size INTEGER NOT NULL DEFAULT 524288` to existing V10 SQLite databases without losing history or queued tasks.
  - Added `AppDb::clear_history()` (clears terminal task rows only; never touches active jobs or files on disk).
- **AppState & Live Snapshot (`src-tauri/src/state.rs`):**
  - Added `build_engine_config(&AppSettings)` and runtime `log_level` filtering for the redacted log buffer.
  - Extended `JobView` with `chat_id`, `message_id`, `chunk_size`, and `worker_grant`.
  - Extended `AppSnapshot` with `queued_jobs`, `active_workers`, `global_workers_budget`, `total_downloaded_bytes`, `total_requests`, `total_retries`, `total_failures`, `avg_latency_ms`, and `dialog_flood_wait_secs`.
- **New & Updated Tauri Commands (`src-tauri/src/commands.rs`, `src-tauri/src/lib.rs`):**
  - Updated `tg_list_chats(limit, force_refresh)` and `tg_list_media(chat_id, limit, offset_id)`.
  - Added strict `validate_settings()` and live propagation in `update_settings()` to `DownloadQueue`.
  - Added `dl_pause_all`, `dl_resume_all`, `dl_cancel_all`, `dl_clear_history`, and path-validated OS-native `sys_open_folder` (explorer / Finder / xdg-open without shell invocation).

---

## 3. Frontend UI/UX Redesign (`src/`)
- **7-View Desktop Architecture:** Dashboard, Telegram Chats, Downloads, Download History, Performance Monitor, Settings, and About — with a fixed desktop sidebar, live telemetry header, and clean responsive layout.
- **Full Dark & Light Themes + Arabic RTL & English LTR:** Class-based Tailwind v4 dark mode (`@custom-variant dark`), native CSP-safe Windows/Arabic typography stack, `tabular-nums` telemetry alignment, `prefers-reduced-motion`, and explicit `dir="ltr"` BiDi isolation for numbers/units/paths in Arabic RTL.
- **Interactive Feedback System:** Created reusable `ActionButton` (default, hover, active scale, loading spinner + duplicate-click prevention, brief success state, error state, disabled, `focus-visible`) and `ConfirmDialog` for destructive actions (`Cancel All`, `Clear History`, `Sign Out`).
- **Stateful Media Download Buttons:** Each media row in Telegram Chats reflects live engine task state (`Download`, `Downloading (%)`, `Paused`, `Queued`, `Completed`, `Retry`) mapped by `(chat_id, message_id)`.
- **Advanced Settings & Live Allocation Preview:** Chunk size selector cards (`256 KiB` / `512 KiB` / `1 MiB`) with safe-resume notice, Adaptive vs Fixed worker controls, live fair-share preview (`1 -> 12`, `2 -> 6/6`, `3 -> 4/4/4`), client+backend validation, and dirty-state Save/Reset bar.
- **Real-Time Performance Monitor:** Live SVG throughput sparkline (last 60 real snapshots), 6 genuine engine metric cards, per-task worker allocation table, and filterable redacted log viewer. Zero fake or simulated metrics.

---

## 4. Verification & Testing
- **Rust Engine (`turbo-engine`):** `80 / 80` tests passing (49 unit tests including 6 new chunk & Telegram FloodWait/cache tests, 2 crash-recovery tests, 29 integration tests including 4 new chunk-size & fixed-worker-cap tests), `cargo fmt --all -- --check` clean, `cargo clippy -p turbo-engine --all-targets -- -D warnings` clean.
- **Frontend Unit Tests:** `7 / 7` `node:test` tests passing in `src/app/settingsLogic.test.ts` covering settings validation, effective worker allocation preview, FloodWait parsing, and media button state derivation.
- **Frontend Build & Real Browser Verification:** `tsc -b && vite build` clean; Playwright verification across Arabic RTL Dark and English LTR Light confirmed zero console errors and visually verified the Arabic BiDi fix.
