# Changelog — V11 to V12 (Stable Integration Release)

## Version
- **Version:** `1.0.0` (V11) → `1.2.0` (V12)
- **Tauri Identifier:** `com.telegramturbo.downloadmanager` (unchanged for seamless in-place MSI/NSIS upgrades)

---

## 1. Critical — Permanent Telegram Session Persistence & Safe Recovery
- Added versioned Win32 DPAPI vaults (`SessionEnvelope` v1 in `telegram_session.dpapi` + `ApiCredentialsEnvelope` v1 in `api_credentials.dpapi`) with zero version/path entropy.
- Implemented crash-safe atomic writes (`write .tmp` → `sync_all()` → read-back verification → `.bak` preservation → safe replace) and automatic `.bak` fallback recovery.
- Implemented non-destructive V11 raw-DPAPI → V12 envelope migration (retaining `.v11.bak`); corrupt or future-version vaults are never overwritten or deleted silently.
- Added automatic startup session restoration (`auth_auto_restore`) that skips the login screen and displays the exact localized toast (`تم استعادة جلسة Telegram بنجاح.` / `Telegram session restored successfully.`).
- Added graceful shutdown hook (`RunEvent::Exit` → `shutdown_disconnect()`) that persists updated DC auth keys without ever calling Telegram `sign_out()`.
- Separated explicit **Sign Out** (with optional API credential wipe checkbox) from confirmation-gated **Delete All User Data** (`auth_delete_all_data`).
- Added **Persistent Session & Local Storage** diagnostics panel in Settings → Advanced.

---

## 2. Upgrade & SQLite Reliability
- Implemented transactional versioned SQLite migrations (`PRAGMA user_version = 2` + `schema_migrations` audit table) with automatic `turbo.sqlite3.pre-v12.bak` backup when upgrading V10/V11 databases.
- Added non-secret `account_meta` table (never stores `api_hash` or session auth keys).
- Added backward-compatible `AppSettings` defaults (`organize_by_channel`, `download_photos`, `download_albums`).

---

## 3. TeleWire Feature Parity (MIT-Compatible)
- Added direct `@username` and `t.me/...` target resolution (`tg_resolve_link`) without requiring a full dialog list load.
- Added Saved Messages (`kind: "saved"`), Archived Chats (`archived: true`), and segmented chat category filters (`All`, `Saved`, `Channels`, `Groups`, `Chats`, `Archived`).
- Added lazy cached chat avatars (`tg_get_chat_avatar`) and zero-RPC inline media thumbnails (`PhotoStrippedSize` / cached JPEG expansion).
- Added full support for high-resolution `Media::Photo` downloads and media albums (`grouped_id` + one-click **Download Album**).
- Added optional automatic channel/date directory organization (`<channel>/<YYYY-MM>/<filename>`).
- Wired `settings.notifications` directly to native OS desktop notifications (`tauri-plugin-notification`) on download completion and failure.

---

## 4. Clean-Room TDL Feature Parity (MIT Rust on `grammers 0.7`, Zero AGPL-3.0 Code)
- Added direct `t.me/<channel>/<msg_id>` and `t.me/c/<id>/<msg_id>` downloads (`dl_enqueue_link`), including full-album option.
- Added filtered chat message/media JSON export (`tg_export_chat_json`) with ID/date/type/query/extension filters and Dry-Run Preview.
- Added chat member JSON export (`tg_export_members_json`) with Dry-Run Preview and Telegram permission transparency.
- Added single & album file uploads (`tg_upload_files`) with real byte-level `upload_progress` reporting in `EngineSnapshot`.
- Added message forward & clone-without-author (`tg_forward_messages` with `drop_author` + `dry_run`) accessible via `TelegramToolsModal` or multi-select checkboxes in the media browser.

---

## 5. Security, Testing & CI Hardening
- Strengthened log secret redaction (`engine/src/redact.rs`) to strip `api_hash`, login codes, passwords, JSON secret fields, and any `key=<32+ hex>` tokens.
- Added 16 dedicated session persistence integration tests (`engine/tests/session_persistence.rs`), link/export unit tests, SQLite V10/V11→V12 migration tests, and frontend link/i18n tests.
- Hardened `.github/workflows/windows-x64-release.yml` to run full workspace tests (`cargo test --workspace --all-targets`), frontend unit tests, and V12 artifact packaging.
