# TDL Feature Parity Report — V12 (Clean-Room Rust Implementation)

## License Compliance Statement
- **Zero AGPL-3.0 code copied or linked.** Original `iyear/tdl` is licensed under AGPL-3.0 and written in Go (`gotd/td`).
- All TDL-parity workflows in Telegram Turbo Download Manager V12 were designed and written from scratch (**clean-room Rust**) on top of `grammers-client 0.7` (MIT / Apache-2.0) and Tauri 2 (MIT / Apache-2.0).
- Project license remains strictly **MIT**.

---

## Feature Parity Matrix

| TDL Workflow | V11 Status | V12 Status | Clean-Room Implementation | Safety / Guardrails |
|---|---|---|---|---|
| **Direct `t.me/.../<msg_id>` & `t.me/c/<id>/<msg_id>` Download** | Missing | **Implemented** | `engine/src/links.rs`, `src-tauri/src/commands.rs` (`dl_enqueue_link`), `TelegramBrowserView.tsx` | Parses public, preview (`/s/`), private (`/c/<id>/<msg>`), and forum topic (`/c/<id>/<topic>/<msg>`) links; optionally enqueues full album. |
| **Filtered Chat Message & Media JSON Export** | Missing | **Implemented** | `engine/src/export.rs`, `engine/src/telegram.rs` (`export_chat_json`), `src-tauri/src/commands.rs` (`tg_export_chat_json`), `TelegramToolsModal.tsx` | Filter by min/max message ID, date range (`since_unix`/`until_unix`), media types, filename/text query, excluded extensions, and max message count. Includes **Dry-Run Preview** and atomic JSON file write. |
| **Chat Member JSON Export** | Missing | **Implemented** | `engine/src/telegram.rs` (`export_members_json`), `src-tauri/src/commands.rs` (`tg_export_members_json`), `TelegramToolsModal.tsx` | Uses `client.iter_participants()` with **Dry-Run Preview** and honest Telegram API permission error reporting when a channel restricts member visibility. |
| **File & Album Upload with Live Byte Progress** | Missing | **Implemented** | `engine/src/telegram.rs` (`upload_files` + `ProgressAsyncReader`), `src-tauri/src/commands.rs` (`tg_upload_files`), `state.rs` (`UploadProgressView`), `TelegramToolsModal.tsx` | Streams local files via `client.upload_stream()`, supports single files or multi-file albums (`client.send_album`), and publishes live byte/file progress in `EngineSnapshot`. |
| **Message Forward & Clone-Without-Author (`drop_author`)** | Missing | **Implemented** | `engine/src/telegram.rs` (`forward_messages` using `tl::functions::messages::ForwardMessages { drop_author }`), `src-tauri/src/commands.rs` (`tg_forward_messages`), `TelegramToolsModal.tsx` | Supports multi-selecting messages directly in the browser, choosing any destination chat, toggling `drop_author`, and running a **Dry-Run Preview** before sending. |
| **Concurrent Multi-Worker Download Engine (`-t` / `-l` parity)** | Implemented | **Preserved** | `engine/src/queue.rs`, `engine/src/adaptive.rs`, `engine/src/engine.rs` | Global worker budget (`1–32`), adaptive or fixed worker cap per file, configurable `256 KiB / 512 KiB / 1 MiB` chunks, strict FloodWait coordination. |
| **Telegram Desktop (`tdata`) Direct Extraction** | Out of scope | **Explicitly Out of Scope** | — | Deliberately omitted in V12 to keep DPAPI session boundaries strictly scoped to authenticated MTProto sessions owned by this application. |
