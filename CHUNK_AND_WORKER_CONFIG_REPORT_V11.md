# Chunk Size & Worker Configuration Report — V11

## 1. Configurable Chunk Sizes (End-to-End Architecture)

### Supported Values (`engine/src/chunk.rs`)
All supported chunk sizes strictly obey Telegram MTProto `upload.getFile` constraints (multiple of `4096` bytes, `≤ 1 MiB` per request):

| Setting Label | Constant | Exact Bytes | 4 KiB Aligned | Recommended Use Case |
| --- | --- | ---: | :---: | --- |
| **256 KiB** | `CHUNK_SIZE_256K` | `262,144` | Yes (`64 × 4096`) | Unstable / high-latency networks |
| **512 KiB** (Default) | `CHUNK_SIZE_512K` | `524,288` | Yes (`128 × 4096`) | Optimal MTProto default for most links |
| **1 MiB** | `CHUNK_SIZE_1M` | `1,048,576` | Yes (`256 × 4096`) | Fast broadband / low-jitter links |

Validation is enforced at three independent layers:
1. **Frontend UI (`src/app/settingsLogic.ts`):** `validateSettings()` rejects any chunk size outside `[262144, 524288, 1048576]`.
2. **Tauri Backend (`src-tauri/src/commands.rs`):** `validate_settings()` checks `is_supported_chunk_size(s.chunk_size_bytes)` before saving to SQLite or updating `DownloadQueue`.
3. **Rust Engine (`engine/src/chunk.rs` & `engine/src/engine.rs`):** `ChunkPlan::new()` enforces `chunk_size > 0 && chunk_size % 4096 == 0` and computes exact final-chunk sizes for arbitrary file sizes including 10 GiB+ files.

### Safe Resume & Per-Task Immutability
- **Task Creation:** When a download is enqueued (`DownloadQueue::add_with_chunk_size` / `add_paused_with_chunk_size`), its `chunk_size` is captured immutably on the job record and persisted to SQLite (`tasks.chunk_size`) as well as the on-disk `.manifest` file.
- **SQLite Migration (`src-tauri/src/db.rs`):** Existing V10 databases are upgraded automatically via `PRAGMA table_info(tasks)` + `ALTER TABLE tasks ADD COLUMN chunk_size INTEGER NOT NULL DEFAULT 524288`, preserving all existing paused and historical tasks.
- **Changing Global Settings:** Updating `chunk_size_bytes` in Settings calls `DownloadQueue::update_engine_config()`, which applies the new chunk size **only to newly queued tasks**. Any existing paused or active task resumes using its original `chunk_size`.
- **Manifest Mismatch Guard (`engine/src/engine.rs`):** Inside `DownloadEngine::prepare()`, if an existing `.manifest` for the same `source_id` and `file_size` has a `chunk_size` that differs from the engine configuration, `prepare()` returns `Err(EngineError::Manifest(...))` immediately rather than overwriting or misaligning partial byte ranges.

---

## 2. Worker Mode, Global Budget & Fair Sharing

### Configuration Parameters (`src-tauri/src/db.rs`, `src-tauri/src/state.rs`)
| Field | Type / Range | Default | Enforcement |
| --- | --- | --- | --- |
| `global_workers_budget` | `usize` (`1..=32`) | `12` | `WorkerBudgetGate` hard ceiling across all active files |
| `max_concurrent_downloads` | `usize` (`1..=8`) | `3` | `DownloadQueue` active job concurrency limit |
| `worker_mode` | `"adaptive"` \| `"fixed"` | `"adaptive"` | Selects `AdaptiveController` vs fixed per-job worker count |
| `fixed_workers` | `usize` (`1..=32`, `≤ global_workers_budget`) | `4` | Sets `initial_workers = fixed_workers` & `per_job_worker_cap = Some(fixed_workers)` in Fixed mode |
| `adaptive_min_workers` | `usize` (`1..=adaptive_max_workers`) | `1` | Starting floor for `AdaptiveController` |
| `adaptive_max_workers` | `usize` (`1..=global_workers_budget`) | `12` | Upper cap (`per_job_worker_cap = Some(adaptive_max_workers)`) in Adaptive mode |
| `max_retries` | `u32` (`0..=20`) | `8` | Passed to `EngineConfig.max_retries` |

### Dynamic Budget Math (`WorkerBudgetGate`)
When `N` files are actively downloading under global budget `B`:
- Base share per file: `floor(B / N)`, remainder distributed 1-by-1 so sum equals `B` (minimum 1 worker per active file when `N ≤ B`).
- Effective per-file cap: `min(fair_share, per_job_worker_cap.unwrap_or(usize::MAX))`.
- Example with default **Adaptive (`1–12`), Global Budget `12`**:
  - `1` active file → up to `12` workers
  - `2` active files → `6 / 6` workers
  - `3` active files → `4 / 4 / 4` workers
- Example with **Fixed (`4` workers), Global Budget `12`**:
  - `1` active file → `4` workers
  - `2` active files → `4 / 4` workers
  - `3` active files → `4 / 4 / 4` workers
- **V10 Backward Compatibility:** `EngineConfig.per_job_worker_cap` defaults to `None`, preserving 100% of V10's dynamic budget behavior and all 70 existing V10 tests without modification.

---

## 3. Telegram `FLOOD_WAIT` & Dialog Caching (`engine/src/telegram.rs`)
- **Dialog Cache (`DialogCache<P>`):** Caches fetched dialogs and peer handles (`HashMap<i64, Chat>`) in memory with a 5-minute TTL and a single-flight `refresh_lock` so concurrent UI mounts or rapid clicks do not issue duplicate `messages.getDialogs` RPCs.
- **FloodWait Parsing:** `parse_flood_wait()` and `parse_file_migrate()` recognize both legacy `FLOOD_WAIT_<N>` / `FILE_MIGRATE_<N>` strings and `grammers-client 0.7` `(value: <N>)` RPC error formatting.
- **Graceful Degradation:** When `FLOOD_WAIT` occurs during dialog refresh, `DialogCache` records the cooldown deadline (`flood_until`) and returns previously cached chats alongside `flood_wait_secs` so the UI keeps the user's chat list visible while showing an exact countdown timer.

---

## 4. Verification Matrix
| Suite | Command | Result |
| --- | --- | --- |
| Rust Formatting | `cargo fmt --all -- --check` | **PASS** (0 diffs across workspace) |
| Rust Clippy (`turbo-engine`) | `cargo clippy -p turbo-engine --all-targets -- -D warnings` | **PASS** (0 warnings) |
| Rust Engine Tests | `cargo test -p turbo-engine --all-targets` | **PASS — 80 / 80** (49 unit + 2 crash recovery + 29 integration) |
| Frontend Logic Tests | `npx --yes tsx --test src/app/settingsLogic.test.ts` | **PASS — 7 / 7** |
| Frontend TypeScript + Vite Build | `npm run build` (`tsc -b && vite build`) | **PASS** |
| Windows Tauri MSI / NSIS Build | GitHub Actions `windows-latest` | Requires Windows CI runner (not executable on Linux container) |

### Key New Rust Integration Tests Added (`engine/tests/engine_tests.rs`)
1. `downloads_verify_exact_bytes_across_256k_512k_and_1m_chunk_sizes`: Verifies byte-for-byte SHA-256 integrity across all three chunk sizes on unaligned file lengths.
2. `changing_global_chunk_size_keeps_resumed_task_safe_and_applies_to_new_tasks`: Proves pausing a `256 KiB` task, changing global settings to `1 MiB`, resuming the paused task safely at `256 KiB`, and starting a new task at `1 MiB` all succeed with exact byte integrity.
3. `resuming_existing_manifest_with_mismatched_chunk_size_returns_manifest_error`: Proves explicit `EngineError::Manifest` protection against chunk-size mismatch on resume.
4. `fixed_worker_cap_respects_per_job_limit_and_global_budget`: Proves `per_job_worker_cap` strictly bounds peak in-flight concurrency in fixed mode while staying within global budget.
