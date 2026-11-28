# Upgrade Compatibility Report — V11 to V12

## 1. Upgrade Identity & Version Alignment
In-place Windows MSI and NSIS upgrades require strict identity continuity while incrementing the semantic version:

| Artifact / Manifest | V11 Value | V12 Value | Upgrade Impact |
|---|---|---|---|
| `src-tauri/tauri.conf.json` → `identifier` | `com.telegramturbo.downloadmanager` | `com.telegramturbo.downloadmanager` | **Identical** — preserves `%APPDATA%\com.telegramturbo.downloadmanager\` |
| `src-tauri/tauri.conf.json` → `productName` | `Telegram Turbo Download Manager` | `Telegram Turbo Download Manager` | **Identical** — Windows Start Menu & Program Files continuity |
| `src-tauri/tauri.conf.json` → `version` | `1.0.0` | `1.2.0` | Clean in-place MSI/NSIS upgrade |
| `src-tauri/Cargo.toml` → `version` | `1.0.0` | `1.2.0` | Aligned |
| `engine/Cargo.toml` → `version` | `1.0.0` | `1.2.0` | Aligned |
| `package.json` → `version` | `1.0.0` | `1.2.0` | Aligned |
| Tauri Dependency Pins | `tauri ~2.12.7` / `@tauri-apps/api 2.12.5` | **Unchanged** | Zero Tauri version mismatch |

---

## 2. Database Migration Strategy (`src-tauri/src/db.rs`)
V12 replaces ad-hoc column checks with transactional versioned SQLite migrations:
- Tracks version via `PRAGMA user_version` (V12 = `2`) and an audit log table `schema_migrations(version, applied_at, description)`.
- **Automatic Pre-Migration Backup:** Whenever opening an existing V10/V11 database with `user_version < 2`, `AppDb::open()` automatically creates `turbo.sqlite3.pre-v12.bak` (if not already present) before executing any DDL.
- **V1 → V2 Migration Steps (atomic `BEGIN IMMEDIATE` transaction):**
  1. Preserves all existing `settings`, `tasks`, and `history` rows verbatim.
  2. Adds `chunk_size` column to `tasks` if upgrading from V10 (`DEFAULT 524288`).
  3. Adds `account_meta` table storing only non-secret account profile fields (`api_id`, `account_id`, `first_name`, `username`, `phone`, `session_version`, `last_restored_at`).
  4. Backfills new `AppSettings` JSON fields safely via `#[serde(default)]` (`organize_by_channel: false`, `download_photos: true`, `download_albums: true`).
  5. Updates `PRAGMA user_version = 2` and inserts migration record.
- **Automated Test Coverage:** `src-tauri/src/db.rs::tests::migrates_v10_and_v11_sqlite_databases_preserving_settings_tasks_and_history` (executed by `cargo test --workspace` on Windows CI) validates full V10/V11 DB upgrades and backup creation.

---

## 3. Session Vault Migration (`V11 Raw DPAPI` → `V12 Versioned Envelope`)
- V11 stored raw Win32 DPAPI-encrypted `Session::save()` bytes directly inside `telegram_session.dpapi`.
- On first launch of V12, `vault::load_session_with_migration()`:
  1. Attempts V12 JSON `SessionEnvelope` parsing first.
  2. Falls back to legacy V11 raw-DPAPI unprotect + `Session::load()` validation.
  3. Preserves original legacy bytes as `telegram_session.dpapi.v11.bak`.
  4. Writes the new V12 JSON `SessionEnvelope` atomically with `sync_all()` + read-back verification.
- **No silent loss:** If the file is corrupt or an unknown future envelope version (`envelope_version > 1`), the file is left untouched and an actionable error is surfaced.

---

## 4. In-Progress Download Compatibility
- Existing `.part` and `.manifest` files remain 100% compatible with V12.
- Each pending task retains its recorded `chunk_size` and `dest_path` in SQLite; enabling `organize_by_channel` in V12 applies only to newly enqueued downloads so paused V11 tasks resume cleanly at their exact existing paths.

---

## 5. Verification Scope Honesty
- **Verified locally (Linux):** V11→V12 session vault migration (`t03_legacy_v11_raw_dpapi_session_migrates_safely_with_v11_backup`), V10/V11→V12 frontend settings normalization (`settingsLogic.test.ts`), manifest backward compatibility (`engine_tests.rs`).
- **Pending Windows CI / Host Verification:** In-place Windows 11 MSI/NSIS upgrade execution over an installed V11 package and `src-tauri` SQLite migration test execution (`cargo test --workspace` on `windows-latest`).
