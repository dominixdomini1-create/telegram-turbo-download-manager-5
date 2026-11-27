# Installation & Build Guide (Windows 11 x64)

## 1. Prerequisites
1. Windows 11 x64 with Visual Studio 2022 C++ Build Tools (Desktop development with C++)
2. Rust stable (`rustup default stable-x86_64-pc-windows-msvc`)
3. Node.js 22 LTS
4. Telegram `api_id` and `api_hash` from https://my.telegram.org

## 2. Generate Real Lockfiles & Verify Gates A–C
```powershell
cargo generate-lockfile
npm install
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test -p turbo-engine --all-targets --locked -- --nocapture
cargo check --workspace --target x86_64-pc-windows-msvc --locked
npm run build
npx tauri build --target x86_64-pc-windows-msvc
```
Installers are produced at:
- `target\x86_64-pc-windows-msvc\release\bundle\msi\*.msi`
- `target\x86_64-pc-windows-msvc\release\bundle\nsis\*.exe`

## 3. Windows Installer Smoke-Test Checklist (Gate D)
1. Install MSI/NSIS cleanly -> verify Start Menu entry and launch.
2. Confirm `turbo.sqlite3` is created in `%APPDATA%\com.telegramturbo.downloadmanager\`.
3. Sign in with a **dedicated Telegram test account** -> verify `telegram_session.dpapi` is created.
4. Download a 100 MB test document -> test Pause, Resume, app restart recovery, and SHA-256 verification.
5. Uninstall cleanly via Windows Settings -> verify clean removal.
