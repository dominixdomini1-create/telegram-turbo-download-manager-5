# Dependency & License Inventory (V10 RC)

- **Project License:** MIT (`LICENSE`). Zero AGPL-3.0 dependencies.
- **Direct Rust Crates:** `tokio` (MIT), `grammers-client` / `grammers-session` / `grammers-tl-types` `0.7` (MIT / Apache-2.0), `crc32fast` (MIT / Apache-2.0), `sha2` (MIT / Apache-2.0), `hex` (MIT / Apache-2.0), `serde` / `serde_json` (MIT / Apache-2.0), `thiserror` (MIT / Apache-2.0), `async-trait` (MIT / Apache-2.0), `windows-sys` (MIT / Apache-2.0), `rusqlite` bundled (MIT + SQLite Public Domain), `tauri` v2 / `tauri-plugin-dialog` / `tauri-plugin-notification` (MIT / Apache-2.0), `uuid` (MIT / Apache-2.0).
- **Direct Frontend Packages:** `react` / `react-dom` (MIT), `vite` (MIT), `tailwindcss` (MIT), `lucide-react` (ISC), `@tauri-apps/api` / `@tauri-apps/cli` (MIT / Apache-2.0).
- **Reproducibility Note:** Generate `Cargo.lock` (`cargo generate-lockfile`) and `package-lock.json` (`npm install --package-lock-only`) on an online machine and commit both before cutting a tagged release.
