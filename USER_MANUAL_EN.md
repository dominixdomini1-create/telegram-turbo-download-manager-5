# User Manual — Telegram Turbo Download Manager (V11)

Welcome to **Telegram Turbo Download Manager V11** for Windows x64 — a native Rust + Tauri 2 desktop download manager built for fast, reliable Telegram MTProto file downloads with a modern Dark/Light desktop interface and full English (LTR) + Arabic (RTL) support.

---

## 1. Secure Sign-In (MTProto + Windows DPAPI)
1. Open the **Dashboard** or **Telegram Browser** view.
2. Enter your Telegram `API ID`, `API Hash` (from `my.telegram.org`), and phone number in international format (e.g., `+2010...`).
3. Click **Send Login Code** and enter the 5-digit code sent by Telegram.
4. If Two-Step Verification (2FA) is enabled on your account, the cloud password step opens automatically.
5. Your MTProto session is encrypted locally with **Windows DPAPI** and never leaves your device.

---

## 2. Browsing Chats & Media with `FLOOD_WAIT` Protection
- Open **Telegram Browser** to inspect your channels, groups, and private chats.
- Dialogs and peer handles are cached in memory to prevent redundant `messages.getDialogs` calls.
- If Telegram enforces a `FLOOD_WAIT`, the app displays a **live countdown timer**, preserves your previously loaded chats instead of wiping the list, and prevents redundant refresh calls until cooldown completes.
- Browse document attachments with real cursor pagination (**Load More** via `offset_id`) and filter by filename or media type (Video, Archive, Document, Audio).
- Each file's **Download** button reflects live Rust engine state: `Download` → `Downloading (%)` → `Paused` → `Queued` → `Completed`.

---

## 3. Configurable Chunk Size
Under **Settings → Engine & Chunking**:
- **256 KiB (262,144 B):** Best for unstable connections or high-latency links.
- **512 KiB (524,288 B — Default / Recommended):** Optimal balance for Telegram MTProto across most connections.
- **1 MiB (1,048,576 B):** Best for fast, low-jitter broadband links (MTProto maximum single-request chunk limit).
- **Safe Resume Guarantee:** Changing the chunk size applies to **new downloads only**. Active or paused tasks retain their original chunk size recorded in both SQLite and the `.manifest` file; mismatched resume attempts are explicitly rejected to protect file integrity.

---

## 4. Worker Allocation & Concurrency Controls
- **Global Worker Budget (`1–32`, default `12`):** Shared fairly across active downloads (for example, with budget 12: 1 file gets up to 12 workers, 2 files get 6/6, 3 files get 4/4/4).
- **Worker Mode (`Adaptive` vs `Fixed`):**
  - **Adaptive (Recommended):** Starts at `Adaptive Min Workers` and scales dynamically up to `Adaptive Max Workers` (within the file's global budget share) based on observed throughput, latency, and `FLOOD_WAIT` feedback.
  - **Fixed:** Maintains a fixed per-file worker cap bounded by the global worker budget.
- The Settings view displays a **live effective worker allocation preview** before you save.

---

## 5. Downloads Queue & History Management
- **Downloads:** Monitor real-time progress, speed, ETA, chunk size, and active workers per task. Use per-task controls to **Pause**, **Resume**, **Retry**, **Cancel**, **Remove**, **Open Folder**, **Copy Path**, or inspect technical **Details**.
- **Bulk Actions:** **Pause All**, **Resume All**, and **Cancel All** (with confirmation modal for destructive actions).
- **Download History:** Filter completed, failed, and cancelled tasks, open destination folders, or **Clear History** with confirmation (never deletes downloaded files on disk).

---

## 6. Real-Time Performance Monitor
The **Performance Monitor** displays real telemetry streamed directly from the Rust download engine (zero simulated values):
- Live throughput SVG chart over the last 60 snapshots.
- Aggregate speed, active workers vs budget, total downloaded bytes, request count, retry count, failure count, and average latency (`ms`).
- Per-task worker allocation table and a sanitized, level-filterable event log (`error` / `warn` / `info` / `debug`).

---

## 7. Crash Recovery & Known Scope
- Completed chunks are tracked with per-chunk **CRC-32** checksums in `.manifest` files and task metadata in **SQLite WAL**, enabling safe pause/resume across restarts, plus optional **SHA-256** verification on completion.
- Supports Telegram document attachments (`Media::Document`) on standard DCs (`DC1–DC5`). See `KNOWN_LIMITATIONS.md` for explicit scope disclosures.
