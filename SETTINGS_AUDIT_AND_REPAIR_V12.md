# Telegram Turbo Download Manager V12 — Settings Audit & Repair Report

## 1. Repository Provenance & Verification Status

- **Provenance:** `LOCAL SNAPSHOT — REMOTE COMMIT NOT VERIFIED`
- **Workspace status:** No `.git` directory is present in the workspace, and the authoritative private GitHub repository (`https://github.com/dominixdomini1-create/telegram-turbo-download-manager-5`, branch `main`) is not accessible without authenticated Git credentials in this environment.
- **Claims boundary:** No commit SHA, branch sync status, push status, or Windows 11 native build output is claimed. All modifications were applied cleanly to this local V12 snapshot without overwriting existing V11/V12 architecture or history.

---

## 2. Root-Cause Forensic Findings & Repairs

### Defect 1 — 750ms Polling Snap-Back & Unsaved Draft Loss (Frontend State Race)
- **Root Cause:** `AppProvider` (`src/app/ctx.tsx`) polled `dl_snapshot` every 750ms and unconditionally executed `setSettings(normalizeSettings(s.settings))`, creating a brand-new object reference every 750ms even when values were unchanged. `SettingsView.tsx` watched `useEffect(() => setDraft(settings), [settings])`, resetting every unsaved edit in `SettingsView` back to persisted values every 750ms (and whenever sidebar theme/language toggles ran).
- **Fix:**
  - Added canonical 19-field value equality (`areSettingsEqual`) and 3-way field-by-field draft reconciliation (`reconcileDraftWithPersisted`) in `src/app/settingsLogic.ts`.
  - Updated `AppProvider` (`src/app/ctx.tsx`) with a monotonic `settingsVersionRef` guard so in-flight `dl_snapshot` polls never overwrite newer `applySettings` saves, and `setSettings` only updates state when values actually changed.
  - Updated `SettingsView.tsx` to reconcile only unmodified fields on external persisted updates, preserving dirty user edits, and added a **Discard Changes** button (Arabic + English).

### Defect 2 — Startup Settings Hydration Race & Hidden SQLite Load Errors
- **Root Cause:** On Tauri startup, `AppProvider` initialized React state to `DEFAULT_SETTINGS` and waited for the background `dl_snapshot` poll instead of calling `get_settings` immediately, causing startup notifications and initial UI direction/theme to briefly use default settings and swallowing SQLite corruption errors silently.
- **Fix:**
  - `AppProvider` now invokes `tauriApi.getSettings()` immediately during startup hydration before firing startup restore notifications, records explicit `settingsLoadError` if SQLite JSON fails to parse, and exposes `reloadSettings()`.
  - `SettingsView.tsx` surfaces `settingsLoadError` in an inline alert banner and calls `reloadSettings()` after `Delete All User Data`.
  - Updated `SettingsView.tsx` fallback SQLite schema label from stale `v2` to `v3` to match `CURRENT_SCHEMA_VERSION = 3` in `src-tauri/src/db.rs`.

### Defect 3 — Frozen `per_job_worker_cap` & Adaptive Zero-Cap Parking (Rust Engine Runtime)
- **Root Cause:** `WorkerBudgetGate` (`engine/src/queue.rs`) only tracked `max_concurrent` and `global_workers`, ignoring `per_job_worker_cap`. Changing `fixed_workers` or `adaptive_max_workers` via `update_settings` never rebalanced running downloads, and `engine/src/engine.rs` clamped `cap_rx` to a frozen start-time `cfg.per_job_worker_cap` while skipping `c == 0` parking in adaptive mode.
- **Fix:**
  - Added `per_job_worker_cap: Option<usize>` to `BudgetState` / `WorkerBudgetGate` in `engine/src/queue.rs` with live `set_per_job_worker_cap()` invoked from `DownloadQueue::update_engine_config()`.
  - Cleared static `cfg.per_job_worker_cap` inside queue-managed `spawn_job` so `cap_rx` enforces per-job limits dynamically both upward and downward (and reports accurate `JobView.worker_grant`).
  - Updated `engine/src/engine.rs` `spawn_ticker` so adaptive mode immediately parks at `0` when `cap == 0`, shrinks `target_tx` immediately on cap reduction, and unparks cleanly when cap rises.

### Defect 4 — Stale Completion Monitor Settings & Log-Level Bypass (Tauri Backend)
- **Root Cause:**
  1. `spawn_job_monitor` (`src-tauri/src/commands.rs`) captured `verify_sha256` and `notifications` at enqueue/resume time, ignoring Settings changes made while a download was running.
  2. `spawn_job_monitor` called `AppState::push_log_arc()` directly, bypassing `log_level` filtering (so `INFO:` completion logs still appeared when `log_level = "error"`).
  3. `auth_delete_all_data` wiped SQLite `settings` without resetting in-memory `EngineConfig`, `QueueConfig`, or `log_level`.
- **Fix:**
  - `spawn_job_monitor` now reads live persisted settings from SQLite upon completion/failure and logs via `AppState::push_log_filtered(&logs, &log_level, ...)`.
  - Added `AppState::apply_runtime_settings(&self, settings)` as a single source of truth used by `update_settings` and `auth_delete_all_data` (resetting to `AppSettings::default()`).

### Defect 5 — `download_photos` / `download_albums` Enforcement Gaps
- **Root Cause:**
  1. `dl_enqueue_link` (`src-tauri/src/commands.rs`) defaulted `include_album` to `true` instead of `settings.download_albums`, and did not enforce `settings.download_photos` for single or album links.
  2. `TelegramBrowserView.tsx` built `albumGroups` without filtering out photos when `download_photos` was disabled, and still displayed/executed `Download Album` when `download_albums` was disabled.
- **Fix:**
  - `dl_enqueue_link` now reads persisted settings to enforce both `download_albums` and `download_photos`.
  - `TelegramBrowserView.tsx` filters `albumGroups` by `settings.download_photos` and gates album download controls on `settings.download_albums`.

### Defect 6 — Path Traversal Validation & Paused Download Restoration After Changing `download_dir`
- **Root Cause:**
  1. `validate_settings` (Rust + TS) did not reject `..` parent traversal segments or NUL bytes in `download_dir`, and `AppSettings` deserialized from SQLite lacked clamping/sanitization.
  2. `enqueue_internal` used strict `validate_restored_path(&base_dir, &p)` for restored tasks, causing paused downloads from a previous `download_dir` to fail restoration after the user changed `download_dir`.
- **Fix:**
  - Added `..` and NUL rejection to `validateSettings` (`src/app/settingsLogic.ts`), `validate_settings` (`src-tauri/src/commands.rs`), `normalizeSettings`, and `AppSettings::sanitized(&self)` (`src-tauri/src/db.rs`).
  - Wrapped `AppDb::save_settings` in an explicit SQLite transaction.
  - Added `validate_persisted_task_path` (`src-tauri/src/state.rs`) so restored paused tasks keep strict traversal protection while still resuming in-place after `download_dir` changes.

---

## 3. End-to-End 19-Setting Verification Matrix

| Setting | UI Control | Persistence (SQLite) | Startup Hydration | Live Runtime Enforcement |
|---|---|---|---|---|
| `download_dir` | Downloads tab + Browse | Transactional JSON + traversal check | Loaded in `AppState::initialize` + `get_settings` | New downloads + safe in-place resume for prior tasks |
| `max_concurrent` | Downloads tab (1–8) | Validated & persisted | Applied to `QueueConfig` | `WorkerBudgetGate::reconfigure` live |
| `global_workers` | Performance tab (1–32) | Validated & persisted | Applied to `QueueConfig` | `WorkerBudgetGate::reconfigure` live |
| `chunk_size_bytes` | Performance tab (256K/512K/1M) | Validated & persisted | Applied to `EngineConfig` | New tasks use new size; active/paused preserve manifest chunk size |
| `worker_mode` | Performance tab (adaptive/fixed) | Validated & persisted | Applied to `EngineConfig` | New/resumed tasks + live `per_job_worker_cap` rebalance |
| `fixed_workers` | Performance tab (1–32) | Validated & persisted | Applied to `EngineConfig` | Live `per_job_worker_cap` rebalance up & down |
| `adaptive_min_workers` | Performance tab (1–32) | Validated (`min <= max`) | Applied to `EngineConfig` | Applied on engine start/resume |
| `adaptive_max_workers` | Performance tab (1–32) | Validated (`min <= max`) | Applied to `EngineConfig` | Live `per_job_worker_cap` + `AdaptiveController::set_max_workers` |
| `max_retries` | Downloads tab (0–20) | Validated & persisted | Applied to `EngineConfig` | Applied to chunk retry loop |
| `auto_resume` | Downloads tab | Persisted | Enforced by `classify_restored_task_action` | Controls `dl_restore_pending` queued vs paused restore |
| `language` | General tab + Sidebar toggle | Persisted | Hydrated via `get_settings` + `<html lang/dir>` | Immediate RTL/LTR + bilingual UI update |
| `theme` | General tab + Sidebar toggle | Persisted | Hydrated via `get_settings` + `.dark` class | Immediate dark/light switch |
| `notifications` | General tab | Persisted | Loaded from SQLite | Read live by `spawn_job_monitor` on complete/fail |
| `verify_sha256` | Downloads tab | Persisted | Loaded from SQLite | Read live by `spawn_job_monitor` on complete & reconcile |
| `log_level` | Advanced tab | Persisted | Applied to `AppState.log_level` | Enforced across `push_log` and `push_log_filtered` |
| `perf_monitoring` | Advanced tab | Persisted | Loaded in `AppProvider` | Gates throughput sampling in `refreshSnapshot` |
| `organize_by_channel` | Downloads tab | Persisted | Loaded on enqueue | Routes into `<channel>/<YYYY-MM>/<filename>` |
| `download_photos` | Downloads tab | Persisted | Loaded in UI & backend | Filters browser media, album groups, and `dl_enqueue_link` |
| `download_albums` | Downloads tab | Persisted | Loaded in UI & backend | Controls album button/handler & `dl_enqueue_link` expansion |

---

## 4. Verification Executed vs. Host-Pending Checks

### Verified in this environment
- **TypeScript Unit Tests (`npx --yes tsx --test src/app/settingsLogic.test.ts`):** 10/10 tests passed (covering chunk sizes, validation including unsafe paths, `areSettingsEqual`, 3-way `reconcileDraftWithPersisted`, worker allocation, FloodWait parsing, media download states, V10/corrupt normalization, link parsing, and AR/EN i18n parity).
- **TypeScript & Vite Production Build (`npx tsc --noEmit` & `npm run build`):** Passed with 0 errors.
- **Browser UI Verification (Playwright Chromium at 1440x900):** Verified zero console errors, Performance settings edit + dirty state, 3-way draft preservation across sidebar language toggle, Save + full page reload persistence, unsafe `download_dir` inline error + Save disable, Discard Changes reset, and Advanced tab `v3 (WAL)` display.

### Pending Rust / Windows 11 Build Host Verification
- `cargo` / `rustc` is not installed in this container environment (`which cargo` returned none).
- On a Windows 11 x64 host with Rust + Tauri 2 toolchain, run:
  ```powershell
  cargo test --workspace
  npm run tauri build
  ```
  New Rust unit tests added for verification on the build host:
  - `engine/src/queue.rs`: `live_update_engine_config_rebalances_per_job_worker_cap_up_and_down`
  - `src-tauri/src/db.rs`: `settings_all_19_fields_persist_across_reopen_and_wal_checkpoint`, `corrupt_settings_json_returns_explicit_error_instead_of_silent_default`
  - `src-tauri/src/state.rs`: `push_log_filtered_strictly_enforces_configured_log_level`, `validate_persisted_task_path_preserves_paused_downloads_after_dir_change_and_blocks_traversal`, `app_state_initialize_and_apply_runtime_settings_enforce_persisted_values`
  - `src-tauri/src/commands.rs`: `validate_settings_rejects_unsafe_paths_and_out_of_range_values`
