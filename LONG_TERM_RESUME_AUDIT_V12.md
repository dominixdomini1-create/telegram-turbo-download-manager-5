# Telegram Turbo Download Manager V12 — Long-Term Download Resume & Crash Recovery Audit
## Scenario: 50 GB File — 80% Progress (40 GB) — 6 Days Offline — Windows 11 x64

> **Methodology (Part 12 Compliance):** Phase 1 of this document was produced strictly from a **read-only source-code inspection** of V12 before any code modifications were made. Confirmed defects discovered during Phase 1 are listed with exact file paths, line numbers, root causes, and focused remediation plans, followed by Phase 2 remediation and post-fix verification evidence.

---

## PHASE 1 — READ-ONLY FORENSIC AUDIT (PRE-FIX BASELINE)

### 1. Exact Recovery Architecture (Source-Code Trace)

Tracing an actual Telegram download end-to-end across `engine/`, `src-tauri/`, and `src/`:

1. **Enqueue & Destination Reservation:**
   - Frontend calls `tauriApi.enqueue(...)` or `tauriApi.enqueueLink(...)` → `src-tauri/src/commands.rs::dl_enqueue` / `dl_enqueue_link` → `enqueue_internal()`.
   - `state.tg.build_chunk_source(chat_id, message_id)` (`engine/src/telegram.rs:1556`) resolves `Chat` via `DialogCache` (or `fetch_dialogs_rpc` up to 200 dialogs), calls `fetch_media_location()` (`get_messages_by_id`), and builds `GrammersChunkSource` containing `(client, chat, message_id, RwLock<tl::enums::InputFileLocation>, session_vault_path)`.
   - Destination path is reserved collision-free via `AppState::reserve_organized_destination()` (`src-tauri/src/state.rs:261`), checking `!reserved`, `!dest.exists()`, `!part_path(dest).exists()`, and `!manifest_path(dest).exists()`.
   - Task metadata is persisted to SQLite (`%APPDATA%\com.telegramturbo.downloadmanager\turbo.sqlite3`) via `AppDb::upsert_task()` (`src-tauri/src/db.rs:426`) with `(id, chat_id, message_id, filename, dest_path, size_bytes, chunk_size, state)`.
   - Job is registered in `DownloadQueue` (`engine/src/queue.rs::add_with_chunk_size`), storing `job.chunk_size` immutably per task so global setting changes never corrupt existing tasks.
   - `spawn_job_monitor()` (`src-tauri/src/commands.rs:429`) subscribes to `JobStatus` transitions to persist `"paused"`, `"failed"`, delete `"cancelled"`, or atomically commit completed records + streaming SHA-256 via `AppDb::complete_task_atomically()`.

2. **Physical Disk Writes & Chunk Ordering:**
   - `engine/src/engine.rs::run()` calls `prepare()` inside `tokio::task::spawn_blocking`.
   - `ChunkPlan::new(spec.size, cfg.chunk_size)` (`engine/src/chunk.rs:39`) validates Telegram MTProto alignment (`offset % 4096 == 0`, `limit` divides 1 MiB, never crosses 1 MiB boundary). Uses `u32` chunk index and `u64` byte offset (`i as u64 * chunk`). For a 50 GiB (`53,687,091,200` B) file at 512 KiB chunks: `102,400` chunks (`u32` max is 4.29B; `u64` / `i64` offsets handle up to 8 EiB).
   - `StdPartFile::open()` (`engine/src/partfile.rs:28`) opens `<dest>.part`, sets length to `spec.size`, and performs positional writes (`FileExt::write_at` on Unix, `FileExt::seek_write` on Windows) from a **single dedicated blocking writer thread** (`writer_loop`, `engine/src/engine.rs:622`).
   - Workers (`engine/src/engine.rs::worker`) fetch chunks via `ChunkSource::fetch()`, enqueue `(index, Vec<u8>)` into a bounded `mpsc` channel (`channel_depth = 32`, bounding RAM to ~16–32 MiB regardless of 50 GB file size).

3. **Flush/Sync Ordering & Manifest Persistence:**
   - In `writer_loop()` (`engine/src/engine.rs:634-667`):
     1. Each chunk is written at `plan.offset(index)` via `pf.write_all_at(...)`.
     2. CRC-32 (`crc32fast::hash(&data)`) is pushed into `unsynced: Vec<(u32, u32)>`.
     3. Every `unsynced.len() >= 64` chunks OR `last_flush.elapsed() >= manifest_interval` (default `750 ms`), or when the channel closes on pause/completion:
        - `pf.sync()?` (`File::sync_data()`, which calls `FlushFileBuffers` on Windows and `fdatasync` on Unix) flushes `.part` data to stable storage **FIRST**.
        - Only AFTER `pf.sync()` succeeds are the `(index, crc)` entries inserted into `manifest.done: BTreeMap<u32, u32>`, marked `ChunkStatus::Verified`, and persisted via `manifest.save_atomic(&mpath)`.
   - Thus, the manifest **never records a chunk whose `.part` bytes have not already been synced to disk**.

4. **Resume Verification & Finalization:**
   - On restart, `prepare()` (`engine/src/engine.rs:335-399`) loads `<dest>.manifest`, checks `source_id`, `file_size`, and `chunk_size` compatibility (rejecting mismatched `chunk_size` with `EngineError::Manifest`), marks recorded chunks `ChunkStatus::Unverified`, and when `cfg.verify_on_resume == true` (default `true`), calls `verify_done()` (`engine/src/manifest.rs:151-177`).
   - `verify_done()` reads **every recorded chunk** from `<dest>.part` using a single reusable `chunk_size` buffer (constant 512 KiB RAM, never loads 50 GB into RAM) and compares `crc32fast::hash` against the recorded CRC-32. Any mismatch or `UnexpectedEof` is removed from `manifest.done`, marked `ChunkStatus::Corrupted`, saved to disk, and re-queued for download.
   - When all chunks complete (`table.complete()`), finalization (`engine/src/engine.rs:1055-1080`) re-verifies every chunk CRC-32 (`verify_on_finalize == true`), syncs `.part`, closes the file handle (required on Windows prior to rename), verifies exact file length, verifies `!dest.exists()` (never overwrites existing user files), atomically renames `.part` → `dest`, and removes `.manifest`.
   - `spawn_job_monitor()` then computes streaming SHA-256 (`engine/src/hash.rs::sha256_file_hex`, constant 1 MiB buffer) when `settings.verify_sha256 == true` and commits to SQLite `history` + deletes `tasks` row in one atomic transaction (`complete_task_atomically`).

---

### 2. Exact Shutdown Behavior (Pre-Fix Findings)

- **`src-tauri/src/lib.rs:58-65` (`RunEvent::Exit`):**
  - Calls ONLY `tauri::async_runtime::block_on(state.tg.shutdown_disconnect())`.
  - `TelegramSessionManager::shutdown_disconnect()` (`engine/src/telegram.rs:913-928`) persists the latest DPAPI session envelope and drops the MTProto `Client` **without** calling `sign_out()` and **without** deleting session/credential files.
  - **CONFIRMED DEFECT (BUG-02):** `RunEvent::Exit` does **NOT** pause active `DownloadQueue` jobs, does **NOT** wait for `writer_loop` to flush unsynced chunks and save the latest manifest before process exit, and does **NOT** checkpoint SQLite WAL. Additionally, naively calling `queue.pause()` during shutdown without a shutdown guard would cause `spawn_job_monitor` to overwrite SQLite `state = "queued"` with `"paused"`, breaking `auto_resume` on the next launch!
- **Windows Shutdown / Sudden Power Loss:**
  - Because `writer_loop` flushes `.part` + `.manifest` every `750 ms` or `64 chunks` (whichever comes first), abrupt power loss loses at most the unsynced tail window (`<= 64 chunks`, i.e., `<= 32 MiB` at 512 KiB chunks, plus in-flight worker buffers).
  - **CONFIRMED DEFECT (BUG-01):** If power loss or filesystem contention corrupts or truncates `<dest>.manifest`, `Manifest::load()` returns `Ok(None)` and `prepare()` sets `fresh = true`, calling `StdPartFile::open(..., fresh = true)` → `file.set_len(0)` which **silently destroys the entire 40 GB `.part` file**!

---

### 3. Exact Manifest Persistence Behavior (Pre-Fix Findings)

- `engine/src/manifest.rs:84-93`: `Manifest::save_atomic()` writes JSON to `<dest>.manifest.tmp`, calls `f.sync_all()`, and calls `fs::rename(&tmp, path)`.
- **CONFIRMED DEFECTS (BUG-01A / BUG-01B / BUG-01C):**
  1. No `<dest>.manifest.bak` backup is maintained prior to replacing `<dest>.manifest`.
  2. No Windows safe-replace fallback if `fs::rename` encounters replace/AV contention.
  3. `Manifest::load()` swallows JSON corruption/truncation as `Ok(None)`, causing `prepare()` to truncate `.part` to 0 bytes.
  4. `prepare()` line 368 requires `part_len == Some(spec.size)`; if a crash occurred before trailing file-length metadata reached disk (or `.part` is shorter than `spec.size`), `reusable` becomes `None` and `set_len(0)` wipes valid earlier chunks.
  5. `StdPartFile::open()` (`engine/src/partfile.rs:35-40`) calls `set_len(size)` without `sync_all()` to commit preallocated length metadata before first manifest write.

---

### 4. Exact Database Restoration Behavior (Pre-Fix Findings)

- `src-tauri/src/db.rs`: SQLite WAL mode (`PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;`), transactional versioned migrations (`PRAGMA user_version = 2`), automatic pre-V12 backup (`turbo.sqlite3.pre-v12.bak`).
- `tasks` table stores `(id, chat_id, message_id, filename, dest_path, size_bytes, chunk_size, state)`.
- `src/app/ctx.tsx:254-261` triggers `tauriApi.restorePending()` (`dl_restore_pending`) automatically once `auth.step === "ready"`.
- `dl_restore_pending` (`src-tauri/src/commands.rs:769-817`) sets `start_paused = !settings.auto_resume || t.state == "paused" || t.state == "failed"`.
- **CONFIRMED DEFECTS (BUG-04 / BUG-05):**
  1. `tasks` does not store `peer_hex` (`PackedChat`) or `media_id`. After 6 days offline, a download from an unjoined public channel (`t.me/...`) or a chat pushed past the top 200 dialogs fails `resolve_chat()` with `"Chat <id> not found in cached dialogs"`.
  2. `enqueue_internal()` does not verify that the re-fetched Telegram message still has the same `media_id` and `size` as the persisted task before resuming.
  3. `list_pending_tasks()` / `dl_restore_pending()` has no explicit exclusion guard for `"cancelled"` or `"completed"` rows if a crash occurred mid-cleanup.
  4. If a crash occurred right after atomic rename (`.part` → `dest`) and manifest deletion but before `db.complete_task_atomically()`, `dl_restore_pending()` fails with `DestinationExists` instead of reconciling the finalized file into `history`.
  5. If the laptop boots offline (before Wi-Fi connects), `ctx.tsx` fails `authAutoRestore()` once and never retries when network connectivity returns (`window` `"online"` event).
  6. Restored paused tasks have `progress = None`, displaying `0 B / 50.0 GB (0.0%)` in the UI until Resume is clicked.

---

### 5. Exact Telegram File-Reference Refresh Behavior (Pre-Fix Findings)

- On restart after 6 days, `dl_restore_pending()` calls `build_chunk_source()`, which calls `fetch_media_location()` (`client.get_messages_by_id(chat, &[message_id])`) — obtaining a **brand-new `file_reference`** before starting chunk requests.
- Mid-download, `GrammersChunkSource::fetch()` (`engine/src/telegram.rs:1941-1955`) catches `FILE_REFERENCE_EXPIRED` and calls `fetch_media_location()`.
- **CONFIRMED DEFECTS (BUG-03A / BUG-03B / BUG-03C / BUG-03D):**
  1. **No media identity verification:** `Ok((fresh_loc, _, _))` discards filename, size, and document/photo ID; an edited message could silently mix bytes from a different file into the `.part` file!
  2. **No single-flight lock:** Up to 12–16 concurrent workers hitting `FILE_REFERENCE_EXPIRED` fire duplicate `get_messages_by_id` RPCs simultaneously, risking FloodWait.
  3. **Incomplete error matching:** Only matches `"FILE_REFERENCE_EXPIRED"`, missing `"FILE_REFERENCE_INVALID"`, `"FILE_REFERENCE_EMPTY"`, or `"FILE_REFERENCE_0_EXPIRED"`.
  4. **Consumes retry budget:** Returns `FetchError::Transient(...)` after refresh, incrementing `failures`, burning `max_retries`, and sleeping in backoff instead of cleanly retrying the chunk with the fresh reference.
  5. **No automated tests** for `FILE_REFERENCE_EXPIRED` refresh, concurrent single-flight refresh, or media-identity mismatch rejection.

---

### 6. Exact Session-Restoration Behavior (Pre-Fix Findings)

- `engine/src/vault.rs`: Versioned JSON envelopes (`SessionEnvelope` v1 in `telegram_session.dpapi`, `ApiCredentialsEnvelope` v1 in `api_credentials.dpapi`) stored in stable `%APPDATA%\com.telegramturbo.downloadmanager\` (outside the installation directory).
- On Windows (`#[cfg(windows)]`), `CryptProtectData` / `CryptUnprotectData` with `CRYPTPROTECT_UI_FORBIDDEN` and `pOptionalEntropy = NULL` (no app-version or exe-path entropy → survives MSI/NSIS upgrades).
- Atomic write (`tmp` → `sync_all()` → read-back verify → `.bak` → replace) + non-destructive V11→V12 migration (`.v11.bak`) + `.bak` fallback + corrupt-file preservation.
- **No artificial expiry exists** on local session vaults, SQLite rows, `.part`, or `.manifest` files; 6 days offline does not expire any local state.
- **Three distinct validity layers:**
  1. **Local session preservation:** Controlled by V12 DPAPI vault & AppData — persists indefinitely across restarts/reboots/upgrades unless explicitly logged out or wiped.
  2. **Telegram authorization validity:** Controlled by Telegram servers — auth keys typically remain valid for months, but can be revoked remotely (user terminates session in Telegram Settings, account TTL/inactivity, security revocation). If revoked, `is_authorized()` returns `false` or RPC returns `AUTH_KEY_UNREGISTERED` / `SESSION_REVOKED`, and the user must re-authenticate; local `.part`/`.manifest`/SQLite progress remains intact until re-authenticated.
  3. **Temporary file-reference validity:** Short-lived server tokens (typically minutes to hours) — **guaranteed to expire over 6 days offline**, requiring fresh `messages.getMessages` lookup with verified media identity.

---

### 7. Pre-Fix Requirement Classification Matrix (Part 12)

| Requirement | Pre-Fix Classification | Exact Evidence / Defect |
|---|---|---|
| Positional single-writer `.part` I/O & 64-bit offsets | **VERIFIED IN SOURCE AND TESTED** | `partfile.rs`, `chunk.rs::ten_gib_file_offsets_and_requests_are_valid` |
| Sync `.part` before manifest persistence | **VERIFIED IN SOURCE AND TESTED** | `engine.rs:644-652`, `crash_recovery.rs` |
| Per-chunk CRC-32 validation on resume & finalize | **VERIFIED IN SOURCE AND TESTED** | `manifest.rs::verify_done`, `engine_tests.rs::corrupted_chunk_on_disk_is_detected_and_refetched` |
| Atomic manifest backup & corrupt-manifest preservation | **FAILED (BUG-01)** | `manifest.rs:76-93`, `engine.rs:366-385` silently truncate `.part` on corrupt `.manifest` |
| Normal app exit flushes active downloads & preserves `queued` | **MISSING / FAILED (BUG-02)** | `src-tauri/src/lib.rs:58-65` does not pause/flush queue or checkpoint SQLite WAL |
| `FILE_REFERENCE_EXPIRED` single-flight refresh + identity check | **PARTIALLY IMPLEMENTED (BUG-03)** | `telegram.rs:1941-1955` lacks identity verification, single-flight lock, and tests |
| Cold-start peer resolution for unjoined/deep chats + restore identity check | **PARTIALLY IMPLEMENTED (BUG-04)** | `db.rs` lacks `peer_hex`/`media_id`; `resolve_chat` limited to top 200 dialogs |
| `auto_resume` policy & crash-after-finalize reconciliation | **PARTIALLY IMPLEMENTED (BUG-05)** | `commands.rs:769-817` lacks explicit cancelled/completed filter & post-rename reconciliation |
| Offline-boot auto-reconnect on network return | **MISSING (BUG-05)** | `src/app/ctx.tsx:215-261` attempts `authAutoRestore` only once |
| 50 GB / 80% deterministic large-file recovery test | **MISSING** | Only 10 GiB offset math and 128 MiB engine tests existed |
| 20-scenario automated regression suite | **PARTIALLY IMPLEMENTED** | Missing 6-day offline, corrupt manifest, incomplete entry, SQLite mismatch, FILE_REFERENCE_EXPIRED, 50 GB recovery, etc. |
| Windows 11 native MSVC / DPAPI / MSI / NSIS live runtime tests | **IMPLEMENTED BUT NOT TESTED (Linux container)** | Must run on Windows 11 x64 (`windows-latest` CI + physical Windows 11 laptop) |

---

### 8. Focused Remediation Plan (Executed in Phase 2)

1. **BUG-01 (`engine/src/manifest.rs`, `engine/src/partfile.rs`, `engine/src/engine.rs`):** Add `.manifest.bak` atomic backup + Windows safe-replace fallback, `Manifest::load_recoverable()`, non-destructive `Corrupted` handling (never truncate existing `.part`), short-`.part` safe recovery, `sync_all()` after `set_len`, and cleanup of `.manifest.bak`/`.tmp` on cancel/finalize.
2. **BUG-02 (`src-tauri/src/state.rs`, `src-tauri/src/db.rs`, `src-tauri/src/commands.rs`, `src-tauri/src/lib.rs`):** Add `shutting_down: Arc<AtomicBool>`, `AppState::shutdown_gracefully()` (bounded pause + flush + `tg.shutdown_disconnect()` + SQLite `wal_checkpoint`), and guard `spawn_job_monitor` against overwriting `"queued"` with `"paused"` during app exit.
3. **BUG-03 (`engine/src/telegram.rs`):** Add `MediaLocationSnapshot`, `verify_media_identity()`, `is_file_reference_error()`, and single-flight `FileReferenceRefresher<L>` with identity enforcement and clean retry without burning `max_retries`.
4. **BUG-04 (`src-tauri/src/db.rs`, `src-tauri/src/commands.rs`, `engine/src/telegram.rs`):** Add SQLite Migration v3 (`peer_hex TEXT`, `media_id INTEGER`), `build_chunk_source_with_hint()` using `PackedChat` unpack with `DialogCache`/`getDialogs` fallback and strict `media_id`/`size` verification on restore.
5. **BUG-05 (`src-tauri/src/db.rs`, `src-tauri/src/commands.rs`, `src-tauri/src/state.rs`, `src/app/ctx.tsx`):** Add `classify_restored_task_action()` policy helper, filter out cancelled/completed rows, reconcile post-rename crash completions, show unverified manifest disk progress on restored paused jobs, and auto-retry `authAutoRestore()` on `window` `"online"` event.
6. **Parts 7, 8, 11 Tests:** Add deterministic 50 GB / 80% recovery test suite (`engine/tests/long_term_recovery.rs`) clearly distinguishing sparse-offset tests, real physical disk-write tests, MockSource tests, and `FILE_REFERENCE_EXPIRED` tests, plus SQLite/restore/upgrade unit tests in `src-tauri/src/db.rs` and `src-tauri/src/state.rs`.

---

## PHASE 2 — REMEDIATION & VERIFICATION RESULTS (POST-FIX)

### 9. Confirmed Defects Fixed

| Defect ID | Files Modified | Root Cause & Implemented Fix |
|---|---|---|
| **BUG-01** | `engine/src/partfile.rs`, `engine/src/manifest.rs`, `engine/src/engine.rs`, `engine/src/queue.rs` | `StdPartFile::open()` now calls `file.sync_all()?` after `set_len()`. `Manifest::save_atomic()` maintains `<dest>.manifest.bak` before atomic replacement with Windows safe-replace retry fallback. `Manifest::load_recoverable()` returns `Missing | Valid | RecoveredFromBackup | Corrupted`. `prepare()` heals primary `.manifest` from `.bak`, refuses to silently truncate non-empty `.part` on `Corrupted` manifest or `file_size` mismatch (returns `EngineError::Manifest`), allows short `.part` (`0 < len <= spec.size`) so `verify_done()` re-verifies valid chunks, and cleans up `.manifest` + `.manifest.bak` + `.manifest.tmp` via `remove_manifest_files()` on cancel/finalize. |
| **BUG-02** | `src-tauri/src/state.rs`, `src-tauri/src/db.rs`, `src-tauri/src/commands.rs`, `src-tauri/src/lib.rs` | Added `shutting_down: Arc<AtomicBool>` and `AppState::shutdown_gracefully()` invoked from `RunEvent::Exit`. Sets `shutting_down`, pauses active/queued jobs so `writer_loop` flushes `.part` + `.manifest` + `.manifest.bak` cleanly (bounded 4 s wait), disconnects Telegram without signing out, and runs `PRAGMA wal_checkpoint(TRUNCATE)`. `spawn_job_monitor` skips persisting `"paused"` when `shutting_down` is true so SQLite `state = "queued"` stays intact for `auto_resume: true`. |
| **BUG-03** | `engine/src/telegram.rs` | Added `MediaIdentity`, `verify_media_identity()`, `is_file_reference_error()` (`FILE_REFERENCE_EXPIRED`/`INVALID`/`EMPTY`/`FILE_REFERENCE_*`), `is_auth_invalid_error()`, `is_permanent_media_error()`, and single-flight `FileReferenceRefresher<L>`. Concurrent workers hitting `FILE_REFERENCE_*` coalesce onto one `get_messages_by_id` refresh, reject edited/replaced media (`media_id` or `size` mismatch), and retry `GetFile` once cleanly without consuming `max_retries`. |
| **BUG-04** | `src-tauri/src/db.rs`, `src-tauri/src/commands.rs`, `engine/src/telegram.rs` | SQLite Migration v3 (`CURRENT_SCHEMA_VERSION = 3`, with `.pre-v12.bak` pre-upgrade backup) adds nullable `peer_hex TEXT` and `media_id INTEGER` to `tasks`. `encode_packed_chat_hex()` / `decode_packed_chat_hex()` persist the 17-byte `PackedChat` handle so `resolve_chat_with_hint()` unpacks peers directly without depending on the top-200 dialog cache. `build_chunk_source_with_hint()` enforces `expected_media_id` and `expected_size` on restore. |
| **BUG-05** | `src-tauri/src/db.rs`, `src-tauri/src/commands.rs`, `src-tauri/src/state.rs`, `src/app/ctx.tsx` | Added `classify_restored_task_action(state, auto_resume)` (`dl_restore_pending` prunes `"cancelled"`/`"completed"`, auto-resumes `"queued"` only when `auto_resume == true`, keeps `"paused"`/`"failed"` paused safely). Reconciles crash-after-rename (`dest.exists() && !part.exists() && !manifest.exists() && len == size_bytes`) directly into `history`. `AppState::snapshot()` loads persisted manifest progress (`load_persisted_progress()`) for restored paused/failed tasks so UI displays real progress instead of `0%`. `ctx.tsx` listens to `window` `"online"` to retry `authAutoRestore()` if initial boot occurred offline. |

---

### 10. Exact 50 GiB at 80% Byte Preservation Math

For a **50 GiB (`53,687,091,200` B)** file using default **512 KiB (`524,288` B)** chunks (`102,400` total chunks; `81,920` chunks = `42,949,672,960` B = `40.00 GiB` at 80%):

- **Normal Windows exit / app close (after BUG-02 fix):**
  - `shutdown_gracefully()` pauses active jobs and awaits `writer_loop` flush + `pf.sync()` + `manifest.save_atomic()` (`.manifest` + `.manifest.bak`) + SQLite WAL checkpoint.
  - **Preserved:** `42,949,672,960` B (all completed chunks up to shutdown).
  - **Possible redownload:** `0` B of completed chunks (at most active in-flight RPCs if network stalls past the 4 s shutdown bound).
- **Sudden power loss / abrupt `kill -9` / BSOD:**
  - `writer_loop` flushes `.part` + `.manifest` every `750 ms` OR `64 chunks` (`32 MiB`), whichever occurs first.
  - Bounded pipeline in memory: `unsynced <= 64 chunks` (`32 MiB`) + bounded channel `<= 32 chunks` (`16 MiB`) + up to `12` in-flight workers (`6 MiB`) = **`<= 108 chunks` (`<= 54 MiB`, ~`0.105%` of 50 GiB)**.
  - **Preserved:** `>= 42,893,049,856` B (`~39.95 GiB`, all synced chunks verified via CRC-32 on resume).
  - **Possible redownload:** At most the unsynced tail window (`<= 54 MiB`), plus any individual 512 KiB chunks failing CRC-32 verification.

---

### 11. Post-Fix Requirement Classification Matrix

| Requirement | Post-Fix Classification | Evidence |
|---|---|---|
| Positional single-writer `.part` I/O & 64-bit offsets (`> 50 GiB`) | **VERIFIED IN SOURCE AND TESTED** | `partfile.rs`, `chunk.rs`, `long_term_recovery.rs::part7_50gib_80_percent_sparse_offset_and_manifest_recovery` |
| Sync `.part` before manifest persistence & `.manifest.bak` recovery | **VERIFIED IN SOURCE AND TESTED** | `manifest.rs`, `engine.rs`, `crash_recovery.rs`, `long_term_recovery.rs::scenario_02/03/04` |
| Non-destructive corrupt-manifest / short-`.part` / size-mismatch safety | **VERIFIED IN SOURCE AND TESTED** | `engine.rs::prepare`, `long_term_recovery.rs::scenario_03/04/05/06/18` |
| Per-chunk CRC-32 validation on resume & finalize + streaming SHA-256 | **VERIFIED IN SOURCE AND TESTED** | `manifest.rs::verify_done`, `hash.rs`, `long_term_recovery.rs::part7_real_physical_80_percent_resume_and_sha256_verification`, `scenario_06/08/19` |
| `FILE_REFERENCE_EXPIRED` single-flight refresh & media identity guard | **VERIFIED IN SOURCE AND TESTED** | `telegram.rs` (4 unit tests), `long_term_recovery.rs::scenario_11/12/13` |
| Local session preservation & corrupt/missing vault handling | **VERIFIED IN SOURCE AND TESTED (Linux); IMPLEMENTED BUT NOT EXECUTED ON WINDOWS (DPAPI)** | `session_persistence.rs` (16 tests), `long_term_recovery.rs::scenario_01/14`, `#[cfg(windows)] windows_dpapi_session_and_credentials_protect_plaintext_on_disk` |
| Normal exit graceful flush + SQLite WAL checkpoint + Migration v3 (`peer_hex`, `media_id`) + `auto_resume` matrix + post-rename reconciliation | **IMPLEMENTED IN SOURCE AND UNIT-TESTED IN CODE; NOT EXECUTED ON LINUX (`src-tauri` requires Windows/GTK libs)** | `src-tauri/src/{state.rs,db.rs,commands.rs,lib.rs}` (requires `windows-latest` CI / Windows 11 execution) |
| Offline-boot `window "online"` auto-reconnect | **VERIFIED IN SOURCE AND TYPE-CHECKED / BUILT** | `src/app/ctx.tsx`, `tsc --noEmit`, `vite build` |
| 20-scenario automated regression suite + 50 GiB / 80% deterministic test | **VERIFIED IN SOURCE AND TESTED (3/3 consecutive runs, 0 flakiness)** | `engine/tests/long_term_recovery.rs` (22/22 passed x3) |
| Real Windows 11 x64 MSVC/DPAPI/MSI/NSIS & live Telegram 6-day offline E2E | **NOT YET EXECUTED (requires physical Windows 11 x64 + live Telegram account)** | Blocked by headless Linux container; manual Windows 11 procedure required |

---

### 12. Executed Verification Commands (This Environment: Headless Linux x64)

| Command | Result | Scope / Notes |
|---|---|---|
| `cargo fmt --all -- --check` | **PASS** | Entire workspace formatted cleanly |
| `cargo clippy -p turbo-engine --all-targets --locked -- -D warnings` | **PASS** | 0 warnings, 0 errors (MSRV 1.80 clean) |
| `cargo test -p turbo-engine --all-targets --locked` | **PASS (128/128)** | 59 lib + 2 crash_recovery + 29 engine_tests + 22 long_term_recovery + 16 session_persistence |
| `cargo test -p turbo-engine --test long_term_recovery` (3x consecutive) | **PASS (22/22 x3)** | 3.27s, 2.78s, 2.81s — zero flakiness |
| `npx --yes tsx --test src/app/settingsLogic.test.ts` | **PASS (8/8)** | All frontend settings/policy unit tests pass |
| `npx tsc --noEmit` / `npm run lint` | **PASS** | Zero TypeScript errors |
| `npm run build` (`vite build`) | **PASS** | Production frontend bundle compiles cleanly |
| `cargo test --workspace` / `cargo clippy --workspace` (`src-tauri`) | **BLOCKED (Linux env)** | `src-tauri` Linux build requires system `pkg-config` + `glib-2.0`/WebKit2GTK (not installed in container); runs on `windows-latest` CI |
| `npx tauri build --target x86_64-pc-windows-msvc` & `#[cfg(windows)]` DPAPI tests | **BLOCKED (Linux env)** | Requires Windows 11 x64 MSVC toolchain & Win32 DPAPI runtime |
| Live Telegram 6-day offline 50 GB download | **NOT EXECUTED** | Requires real Telegram account, network, and Windows 11 laptop |

