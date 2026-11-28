# Test & Gate Status Report — V12

## 1. Finding ID Resolution Summary (V11 Audit → V12)

| Finding ID | Category | V11 State | V12 Resolution | Verification Status |
|---|---|---|---|---|
| **V12-SESS-01** | Session Persistence | Raw DPAPI blob without versioning, atomic `.bak`, or saved API credentials; app started disconnected until manual restore | Implemented versioned `SessionEnvelope` v1 + `ApiCredentialsEnvelope` v1 with atomic write (`tmp` + `sync_all()` + read-back verify + `.bak`), automatic startup `auth_auto_restore`, and exact AR/EN toast notification | **Verified (16/16 Rust tests + Frontend i18n test)**; Windows DPAPI runtime executes on Windows CI |
| **V12-SESS-02** | V11 Migration Safety | No non-destructive legacy migration path | `load_session_with_migration()` detects V11 raw DPAPI blobs, saves `.v11.bak`, writes V12 envelope atomically, and never deletes corrupt/unknown files | **Verified (`t03`, `t04`, `t05`, `t06`)** |
| **V12-SESS-03** | Shutdown vs Logout | No explicit `RunEvent::Exit` graceful session flush | Added `RunEvent::Exit` → `shutdown_disconnect()` (persists updated DC keys without calling `sign_out()`), plus separate explicit `auth_logout(wipe_credentials)` and `auth_delete_all_data()` | **Verified (`t09`, `t10`, `t14`)** |
| **V12-DB-01** | SQLite Upgrade Safety | Ad-hoc schema creation without versioned migrations or pre-upgrade backup | Implemented transactional `PRAGMA user_version = 2` + `schema_migrations` + automatic `turbo.sqlite3.pre-v12.bak` + non-secret `account_meta` table | **Code + unit test added** (`src-tauri/src/db.rs`); executes on Windows CI |
| **V12-TW-01** | TeleWire Parity | No direct link resolution, no Saved/Archived categories, no avatars/thumbnails, no `Media::Photo`/albums, no channel/date folders, notifications unwired | Implemented `links.rs`, `tg_resolve_link`, `tg_get_chat_avatar`, zero-RPC thumbnails, `Media::Photo`, albums, `<channel>/<YYYY-MM>/` organizer, and `tauri-plugin-notification` alerts | **Verified (Rust unit tests + UI build + Playwright check)**; live Telegram API requires Windows 11 manual test |
| **V12-TDL-01** | Clean-Room TDL Parity | No direct `t.me/.../<msg_id>` download, JSON export, member export, uploads, or forward/clone | Implemented clean-room Rust `export.rs`, `dl_enqueue_link`, `tg_export_chat_json`, `tg_export_members_json`, `tg_upload_files` (with byte progress), `tg_forward_messages` (`drop_author` + `dry_run`), and `TelegramToolsModal` | **Verified (Rust unit tests + TS build)**; live Telegram API requires Windows 11 manual test |
| **V12-CI-01** | CI Coverage | Workflow only ran `-p turbo-engine` tests and omitted frontend unit tests | Updated `.github/workflows/windows-x64-release.yml` to run `cargo test --workspace --all-targets`, frontend `node:test` suite, and V12 artifact naming | **Workflow updated; runs on next GitHub Actions push** |

---

## 2. Executed Local Verification Gates (Linux Container)

| Gate | Command | Result | Scope / Notes |
|---|---|---|---|
| **Rust Format** | `cargo fmt --all -- --check` | **PASS** | Covers entire workspace (`engine/` + `src-tauri/`) |
| **Rust Clippy (`turbo-engine`)** | `cargo clippy -p turbo-engine --all-targets -- -D warnings` | **PASS (0 warnings)** | Full engine library, binary, and integration tests |
| **Rust Engine Unit & Integration Tests** | `cargo test -p turbo-engine --all-targets` | **PASS (102 / 102)** | 55 unit + 2 crash recovery + 29 engine integration + 16 session persistence tests |
| **Frontend Unit Tests** | `npx --yes tsx --test src/app/settingsLogic.test.ts` | **PASS (8 / 8)** | Chunk sizes, worker allocation, FloodWait parser, V10/V11→V12 settings migration, `t.me` link parser, 100% AR/EN i18n parity & exact restore strings |
| **Frontend TypeScript + Vite Build** | `npm run build` / `compile_applet` + `lint_applet` | **PASS** | Zero TypeScript or bundler errors |
| **Browser Visual & Console Audit** | Playwright headless Chromium (`1440x900`) | **PASS (0 console errors, 0 overflow)** | Verified AR RTL Dark (Dashboard, Chats/Auth, Settings Downloads & Advanced) and EN LTR Light (Settings Advanced & About) |

---

## 3. Windows CI & Live-Environment Gates (Executed Outside Linux Container)
The following gates cannot execute inside a Linux container without MSVC, Windows DPAPI, WebView2, or live Telegram credentials and are explicitly deferred to **GitHub Actions (`windows-latest`)** and the **Manual Windows 11 Test Plan** (`MANUAL_WINDOWS11_TELEGRAM_TEST_PLAN_V12.md`):
1. `cargo clippy --workspace --all-targets -- -D warnings` (including `src-tauri` Win32/Tauri targets).
2. `cargo test --workspace --all-targets` (runs real Win32 DPAPI assertions in `session_persistence.rs` and SQLite V10/V11→V12 migration test in `src-tauri/src/db.rs`).
3. `npx tauri build --target x86_64-pc-windows-msvc` (MSI + NSIS packaging & SHA-256 verification).
4. Live Telegram MTProto end-to-end testing on Windows 11 x64 (login, restart auto-restore, V11→V12 in-place upgrade, direct links, photos/albums, export, upload, forward).
