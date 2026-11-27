# Telegram Turbo Download Manager (Unified Final Edition)

Built on **Candidate C's** native Rust `turbo-engine` foundation, upgraded with the strongest verified components and fixes from the engineering audit:
- **Core Engine (Candidate C, fixed):** Native Tokio async parallel 512 KiB chunk engine, positional disk I/O, fsync-before-record CRC-32 `.manifest` crash recovery, `FloodGate`, `DcManager`, `AdaptiveController`, and fixed `DownloadQueue` (atomic resume + cancel-on-paused cleanup).
- **Real Telegram MTProto (`engine/src/telegram.rs`):** `grammers-client` (MIT/Apache-2.0 — zero AGPL-3.0) with phone/code/2FA authentication, chat/channel/media browsing, and `GrammersChunkSource` implementing `ChunkSource`.
- **Security & Large-File Hardening:** Windows DPAPI (`CryptProtectData`/`CryptUnprotectData`) session vault (`engine/src/vault.rs`), streaming 1 MiB SHA-256 verification (`engine/src/hash.rs`, zero OOM on 10+ GB files), and fixed secret redactor (`engine/src/redact.rs`).
- **Desktop Shell & Bilingual UI (Tauri 2 + Candidate A EN/AR RTL + Candidate B Schema/Telemetry):** Embedded SQLite (WAL mode) replacing PostgreSQL, with Arabic RTL / English LTR switching and sanitized live logs.

## Build & Run on Windows 11 x64
Prerequisites:
1. [Rust (rustup, stable MSVC)](https://rustup.rs/) + Visual Studio C++ Build Tools
2. [Node.js 22 LTS](https://nodejs.org/)
3. Telegram `api_id` and `api_hash` from [my.telegram.org](https://my.telegram.org)

Run in PowerShell:
```powershell
.\scripts\build-windows.ps1
```
Or push to GitHub to trigger `.github/workflows/windows-x64-release.yml` and download the `.msi` / `.exe` installer from Actions Artifacts.
