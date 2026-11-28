# Session Persistence & Recovery Report — V12

## 1. Executive Summary
V12 elevates Telegram session durability to a first-class architectural guarantee. Users sign in **once**, and their encrypted MTProto session and API credentials survive normal app closures, OS restarts, crashes, in-place MSI/NSIS upgrades (`1.0.0` → `1.2.0`), and V11 → V12 migrations without ever returning to the login screen unless Telegram explicitly revokes the authorization or the user clicks **Sign Out** / **Delete All User Data**.

---

## 2. Storage Architecture & Stable AppData Location
- **Tauri Application Identifier:** `com.telegramturbo.downloadmanager` (unchanged from V10/V11).
- **Stable Windows Storage Path:** `%APPDATA%\com.telegramturbo.downloadmanager\`
  - `telegram_session.dpapi` — Versioned JSON envelope (`SessionEnvelope` v1) containing Win32 DPAPI-encrypted `grammers-session` bytes.
  - `telegram_session.dpapi.bak` — Atomic rollback copy preserved on every save.
  - `telegram_session.dpapi.v11.bak` — Non-destructive backup created automatically when migrating a legacy V11 raw-DPAPI file.
  - `api_credentials.dpapi` (+ `.bak`) — Versioned JSON envelope (`ApiCredentialsEnvelope` v1) storing `api_id` and Win32 DPAPI-encrypted `api_hash`.
  - `turbo.sqlite3` (+ `turbo.sqlite3.pre-v12.bak`) — SQLite WAL database with non-secret `account_meta`, settings, pending tasks, and completed history.
- **No secrets in SQLite, `localStorage`, or logs:** `api_hash` and MTProto auth keys are never written to SQLite, web storage, or engine logs.

---

## 3. Win32 DPAPI Hardening & Atomic Write Protocol
Implemented in `engine/src/vault.rs`:
- **Zero version/path-coupled entropy:** `CryptProtectData` / `CryptUnprotectData` are invoked with `CRYPTPROTECT_UI_FORBIDDEN` and `pOptionalEntropy = NULL`, scoped strictly to the current Windows user account so MSI/NSIS binary replacement never breaks decryption.
- **Atomic crash-safe replacement (`write_bytes_atomic_with_backup`):**
  1. Reject empty payloads before touching disk.
  2. Write complete bytes to `<target>.tmp` and call `File::sync_all()`.
  3. Read back `<target>.tmp` and verify exact byte-for-byte equality.
  4. Copy existing valid `<target>` to `<target>.bak` (if present).
  5. Replace `<target>` atomically (Windows-safe rename/replace sequence) and clean up `.tmp`.

---

## 4. Startup Auto-Restore & Non-Destructive Recovery
Implemented in `engine/src/telegram.rs` (`TelegramSessionManager::auto_restore`), `src-tauri/src/commands.rs` (`auth_auto_restore`), and `src/app/ctx.tsx`:
1. On desktop launch, `AppProvider` calls `auth_auto_restore` automatically.
2. Backend loads `api_credentials.dpapi` and `telegram_session.dpapi` via `load_session_with_backup_fallback()`:
   - **V11 Legacy Migration:** If `telegram_session.dpapi` is a raw V11 DPAPI blob, decrypts it, validates `Session::load`, preserves `telegram_session.dpapi.v11.bak`, writes the V12 JSON envelope atomically, and continues.
   - **Primary Corrupt + Valid `.bak`:** Recovers cleanly from `.bak`, rewrites primary atomically, and logs recovery.
   - **Corrupt / Unsupported Version:** Returns structured `VaultError` without **ever** overwriting or deleting the file on disk.
3. Connects to Telegram MTProto, verifies `client.is_authorized()`, refreshes session bytes if DC keys updated, persists non-secret `account_meta`, and transitions directly to `LiveAuthState::Ready`.
4. Displays the exact localized restore confirmation toast:
   - Arabic: `تم استعادة جلسة Telegram بنجاح.`
   - English: `Telegram session restored successfully.`

---

## 5. Safe Shutdown vs Explicit Logout vs Delete All Data
| Action | Handler | Calls Telegram `sign_out()`? | Deletes Session Vault? | Deletes API Credentials? | Deletes SQLite History/Tasks? |
|---|---|---|---|---|---|
| **Normal Close / Window Exit** | `RunEvent::Exit` → `shutdown_disconnect()` | **NO** | **NO** (persists latest DC keys!) | **NO** | **NO** |
| **Explicit Sign Out** | `auth_logout(wipe_credentials)` | **YES** (best-effort) | **YES** (primary + `.bak` + `.v11.bak`) | Optional checkbox | **NO** (clears `account_meta` only) |
| **Delete All User Data** | `auth_delete_all_data()` (explicit confirm dialog) | **YES** (best-effort) | **YES** | **YES** | **YES** (disk downloads untouched) |

---

## 6. Verification Evidence
- **Verified locally (Linux container):** 16/16 integration tests in `engine/tests/session_persistence.rs` PASS (`t01`–`t16`: roundtrip, consecutive restarts, V11 legacy migration + `.v11.bak`, corrupt-file preservation, future-version preservation, `.bak` recovery, empty-payload rejection, API credentials vault, normal shutdown vs explicit logout, auto-restore diagnostics, secret redaction).
- **Verified on Windows CI (`windows-latest`):** `#[cfg(windows)]` assertions inside `t15_dpapi_protect_and_unprotect_roundtrip_and_tamper_detection` verify real Win32 DPAPI ciphertext non-plaintext + tamper rejection.
