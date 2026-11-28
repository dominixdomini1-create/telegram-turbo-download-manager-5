# User Manual — Telegram Turbo Download Manager (V12)

Welcome to **Telegram Turbo Download Manager V12** for Windows x64 — a native Rust + Tauri 2 desktop download manager and Telegram power-tool built with direct MTProto (`grammers-client 0.7`), permanent Windows DPAPI session persistence, full English (LTR) + Arabic (RTL) support, and Dark/Light themes.

---

## 1. Sign-In & Permanent Session Persistence (Win32 DPAPI)
1. Open **Telegram Chats** and enter your Telegram `API ID`, `API Hash` (from `my.telegram.org`), and phone number in international format (e.g., `+2010...`).
2. Enter the Telegram login code (and your 2FA cloud password if enabled).
3. Your session and API credentials are encrypted locally via **Windows DPAPI** (`%APPDATA%\com.telegramturbo.downloadmanager\`) inside versioned V12 vaults with automatic `.bak` atomic backups.
4. **Automatic Startup Restore:** On every future launch — including after Windows restarts and in-place MSI/NSIS updates — the app restores your session automatically without showing the login screen and displays:
   > `Telegram session restored successfully.`
5. **Safe Exit vs Sign Out vs Delete All Data:**
   - Closing the app normally saves updated DC keys and **never** signs you out.
   - Clicking **Sign Out** ends the session and clears the session vault (with an optional checkbox to also clear saved API credentials).
   - **Settings → Advanced → Delete All User Data** requires explicit confirmation and wipes vaults + SQLite records without deleting your downloaded files on disk.

---

## 2. Browsing Chats, Direct Links, Photos & Albums
- **Direct Link Bar:** Paste any `@username`, `t.me/<channel>`, `t.me/<channel>/<msg_id>`, or `t.me/c/<id>/<msg_id>` link at the top of **Telegram Chats**:
  - Click **Open Chat** to resolve and jump directly into the channel/user without loading all dialogs.
  - Click **Direct Download** on any message link to enqueue the attachment (or full album when enabled) immediately.
- **Chat Categories & Lazy Avatars:** Filter by **All**, **Saved**, **Channels**, **Groups**, **Chats**, and **Archived**. Chat avatars load lazily and are cached in memory.
- **Media Browser:** Supports documents, videos, audio, archives, high-resolution **Photos**, and **Albums** (`grouped_id`) with zero-RPC inline thumbnails and one-click **Download Album**.
- **FloodWait Protection:** Dialogs are cached in memory; if Telegram enforces `FLOOD_WAIT`, a live countdown banner appears while keeping previously loaded chats accessible.

---

## 3. Telegram Tools (Export · Upload · Forward / Clone)
Click **Telegram Tools** in any open chat (or select messages via checkboxes and click **Forward / Clone Selected**):
- **Export Messages JSON:** Filter by message ID range, media types, text/filename query, and excluded extensions. Always test with **Dry-Run Preview** before writing the atomic `.json` export file.
- **Export Members JSON:** Export group/channel members where permitted by Telegram API visibility and admin permissions (with **Dry-Run Preview**).
- **Upload Files / Album:** Pick one or more local files, add an optional caption, toggle **Send as Album**, and track real byte-level upload progress.
- **Forward / Clone:** Forward selected message IDs to any loaded/resolved chat, optionally enabling **Clone without author tag (`drop_author`)** and previewing with **Dry-Run Preview**.

---

## 4. Download Engine, Chunk Size, Workers & Folder Organization
- **Chunk Size (`256 KiB` / `512 KiB` default / `1 MiB`):** Configured in **Settings → Performance**. Changes apply to **new downloads only** so paused tasks resume safely.
- **Worker Modes (`Adaptive` vs `Fixed`) & Global Worker Budget (`1–32`):** Fairly rebalanced across active downloads in real time.
- **Automatic Folder Organization:** Enable **Settings → Downloads → Organize Folders by Channel & Month** to save new downloads automatically under `<download_dir>/<channel>/<YYYY-MM>/<filename>`.
- **Desktop Notifications:** Toggle **Settings → General → Desktop Notifications** for native Windows completion and failure alerts.

---

## 5. Crash Recovery & Verification
- Completed chunks are verified with per-chunk **CRC-32** checksums in `.manifest` files, task states persist in versioned **SQLite WAL** (`v2`), and optional **SHA-256** digests are recorded in Download History.
- See `KNOWN_LIMITATIONS.md` for explicit scope disclosures.
