# Security Audit — V12

## 1. Secret Storage & Cryptographic Boundaries
| Asset | Storage Mechanism | Protection | Never Stored In |
|---|---|---|---|
| **Telegram MTProto Session Auth Keys** | `%APPDATA%\com.telegramturbo.downloadmanager\telegram_session.dpapi` | Win32 DPAPI (`CryptProtectData`, `CRYPTPROTECT_UI_FORBIDDEN`, current Windows user scope) inside versioned JSON `SessionEnvelope` v1 | SQLite, `localStorage`, sessionStorage, logs, `.manifest` |
| **Telegram `api_hash`** | `%APPDATA%\com.telegramturbo.downloadmanager\api_credentials.dpapi` | Win32 DPAPI inside `ApiCredentialsEnvelope` v1 | SQLite (`account_meta` stores non-secret `api_id` only), `localStorage`, logs |
| **Telegram Login Codes & 2FA SRP Passwords** | Ephemeral RAM only during interactive auth | Dropped immediately after verification; never written to disk | Disk, SQLite, logs |
| **Non-Secret Profile Metadata** | SQLite `account_meta` table | Local WAL DB (`api_id`, `account_id`, `first_name`, `username`, `phone`, `session_version`, `last_restored_at`) | Remote telemetry (none exists) |

---

## 2. Log Redaction Verification (`engine/src/redact.rs`)
- Every engine log line passes through `turbo_engine::redact::redact_secrets()` before being buffered in `AppState::logs`.
- Redacts:
  - Sensitive key-value pairs (`api_hash`, `password`, `code`, `token`, `secret`, `auth_key`, `session`, `encrypted_payload_hex`, `encrypted_api_hash_hex`, etc.).
  - JSON secret fields (`"api_hash":"..."`, `"encrypted_payload_hex":"..."`, etc.).
  - Any `key=<32+ hex chars>` value regardless of key name.
  - Bare 32+ character hex strings (API hashes / session payloads) and bare 5–6 digit login codes in code-bearing log lines.
- Covered by unit tests (`redact::tests::*`) and integration test `t13_secret_redaction_strips_api_hash_codes_passwords_and_session_hex` + `t16_diagnostics_never_expose_api_hash_or_raw_session_bytes`.

---

## 3. Path Traversal & File System Safety
- **Organized Downloads (`<channel>/<YYYY-MM>/<filename>`):** Channel titles and filenames pass through `sanitize_filename()` (strips `..`, slashes, Windows reserved device names `CON`/`NUL`/`PRN`, BiDi override spoofing chars, and control bytes) and `validate_restored_path()` + `safe_join()` before opening any file.
- **JSON Exports & File Uploads:** All caller-supplied `output_path` and `file_paths` in `tg_export_chat_json`, `tg_export_members_json`, and `tg_upload_files` explicitly reject `Component::ParentDir` (`..`).
- **Atomic Writes:** Session vaults, API credential vaults, `.manifest` files, and JSON exports all write to `.tmp` + `sync_all()` before atomic replacement, preventing partial writes or corruption on sudden power loss.

---

## 4. Tauri Capabilities & External Surface
- `src-tauri/capabilities/default.json` grants minimal capabilities: `core:default`, `dialog:allow-open`, `notification:default`.
- Zero embedded web servers, zero proxy servers, zero analytics/telemetry SDKs, zero `window.eval` / `dangerouslySetInnerHTML`.
- All rendered inline avatars/thumbnails are base64 `data:image/jpeg;base64,...` strings rendered in `<img>` elements with `referrerPolicy="no-referrer"`.

---

## 5. License Hygiene
- **MIT** codebase throughout; zero AGPL-3.0 code or binaries incorporated from `iyear/tdl`.
