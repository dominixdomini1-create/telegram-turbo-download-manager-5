# Third-Party Licenses & Notices

This project is licensed under the **MIT License** and intentionally avoids AGPL-3.0 dependencies.

- **Rust Core & MTProto:** `tokio` (MIT), `grammers-client` / `grammers-session` / `grammers-tl-types` (MIT / Apache-2.0), `crc32fast` (MIT / Apache-2.0), `sha2` (MIT / Apache-2.0), `serde` / `serde_json` (MIT / Apache-2.0), `thiserror` (MIT / Apache-2.0), `async-trait` (MIT / Apache-2.0), `windows-sys` (MIT / Apache-2.0), `rusqlite` (MIT, bundled SQLite Public Domain), `tauri` v2 (MIT / Apache-2.0).
- **Frontend:** `react` / `react-dom` (MIT), `vite` (MIT), `tailwindcss` (MIT), `lucide-react` (ISC), `@tauri-apps/api` (MIT / Apache-2.0).
- Run `cargo deny check licenses` in Windows CI to verify all transitive crates prior to distribution.
