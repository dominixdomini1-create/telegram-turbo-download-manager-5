# Security Audit Summary — V10 Release Candidate

- **Session Protection:** Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`, current-user scope, `CRYPTPROTECT_UI_FORBIDDEN`) in `engine/src/vault.rs`. Zero hardcoded encryption keys.
- **Secret Redaction:** `engine/src/redact.rs` redacts `api_hash`, passwords, tokens, and bare 5–6 digit login codes before any log is stored or shown in UI.
- **Filesystem Safety:** `engine/src/sanitize.rs` strips path traversal (`../`), Windows reserved device names (`CON`, `NUL`, `COM1`..`LPT9`), and Unicode BiDi spoofing characters; `src-tauri/src/state.rs` enforces Unicode case-insensitive Windows path reservation and validates restored SQLite paths against `download_dir`.
- **Persistence Integrity:** Atomic SQLite transactions (`complete_task_atomically`) prevent losing task records on history write failures; `dl_cancel` and `dl_remove` await engine shutdown before releasing destination paths.
- **Pending Online Security Tools:** Run `cargo audit`, `cargo deny check`, `cargo clippy -- -D warnings`, and `npm audit` on the online Windows build runner once lockfiles are generated.
