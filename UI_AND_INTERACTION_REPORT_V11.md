# UI & Interaction Engineering Report — V11

## 1. Visual Design System & Desktop Architecture
- **Layout:** Persistent desktop navigation rail (`240px` fixed sidebar) paired with a slim live-telemetry top header (`56px`) and scrollable single-purpose main workspace across 7 views:
  1. **Dashboard (`DashboardView.tsx`):** Connection card, 4 real-time KPI tiles (Aggregate Speed, Active Downloads, Completed, Active Workers / Budget), active transfer strip, current engine configuration summary, and recent completions.
  2. **Telegram Chats (`TelegramBrowserView.tsx`):** Two-pane chat list + document media browser, cached dialog age & FloodWait live countdown banner, media type filters, filename search, real cursor pagination (**Load More** via `offset_id`), and stateful per-file Download buttons.
  3. **Downloads (`DownloadsView.tsx`):** Queue filters (All / Active / Paused / Queued / Failed), bulk controls (Pause All, Resume All, Cancel All with confirmation), per-task progress bars, live speed/ETA/chunk-size/worker telemetry, and a slide-over/modal Technical Details inspector.
  4. **Download History (`HistoryView.tsx`):** Completed/Failed/Cancelled archive with search, status filter, Open Folder, Copy Path, Retry, Remove, and confirmed Clear History (non-destructive to disk files).
  5. **Performance Monitor (`PerformanceMonitorView.tsx`):** Live SVG throughput area chart (up to 60 real snapshots), 6 engine KPI cards (Speed, Active Workers, Total Downloaded, Requests, Retries/Failures, Avg Latency), per-task worker allocation table, and level-filterable sanitized event log.
  6. **Settings (`SettingsView.tsx`):** Grouped sections for Download Directory, Engine & Chunk Size (`256 KiB` / `512 KiB` / `1 MiB`), Worker Mode (`Adaptive` / `Fixed`) with live effective allocation preview, Concurrency & Retries, Interface (Theme/Language), and Diagnostics/Logging, plus sticky Save/Reset feedback when dirty.
  7. **About (`AboutView.tsx`):** Architecture capabilities, security guarantees (Windows DPAPI, CRC-32 manifests, SHA-256 verification, redacted logs), and explicit scope disclosure.

---

## 2. Theme, Typography & BiDi / RTL System
- **Dark & Light Parity:** Class-based Tailwind CSS v4 dark mode (`@custom-variant dark (&:where(.dark, .dark *));`) with slate-neutral dark surfaces (`#0b1120` / `#111827`) and crisp light surfaces (`#f8fafc` / `#ffffff`) paired with a single primary Telegram-blue accent (`#0284c7` / `#38bdf8`) and semantic status tokens (emerald, amber, rose).
- **CSP-Safe Typography:** Native Windows / Arabic desktop font stack (`Segoe UI Variable`, `Segoe UI`, `Cairo`, `Tahoma`, `Noto Sans Arabic`, `system-ui`) configured in `src/index.css` so Tauri's strict `default-src 'self'` CSP never triggers blocked external font requests.
- **Numeric Precision:** `tabular-nums` applied to all speeds, percentages, worker counts, byte totals, latency readouts, and ETA timers to eliminate horizontal jitter during live updates.
- **RTL BiDi Isolation:** Numeric/unit readouts (`0 B/s`, `0 / 12`, `512 KiB`, `262,144 B`, `6 / 6 (12)`) and brand/version headers (`Telegram Turbo V11`) are explicitly isolated with `dir="ltr"` so Arabic RTL rendering never reverses units, slashes, or numbers.
- **Reduced Motion:** `prefers-reduced-motion: reduce` disables non-essential transitions and animations cleanly.

---

## 3. Interactive Feedback & Control State Machine
- **`ActionButton` (`src/components/ActionButton.tsx`):**
  - States implemented: `default`, `hover`, `active` (`active:scale-[0.98]`), `loading` (inline spinner + click lock to prevent duplicate async Tauri invocations), `success` (brief emerald confirmation with check icon), `error` (rose feedback), `disabled`, and keyboard `focus-visible` ring.
  - Supports explicit `size` (`xs` / `sm` / `md`) and semantic `variant` (`primary` / `secondary` / `ghost` / `danger` / `success`).
- **Stateful Telegram Media Download Button (`deriveMediaButtonState` in `src/app/settingsLogic.ts`):**
  - Maps each media item's `(chat_id, message_id)` against the live `AppSnapshot.jobs` list from Rust:
    - Idle → `Download`
    - Active → `Downloading (XX%)` (navigates to Downloads or displays progress)
    - Paused → `Paused` (resumes on click)
    - Queued → `Queued`
    - Completed → `Completed` (opens destination folder)
    - Failed / Cancelled → `Retry`
- **Confirmation Modal (`src/components/ConfirmDialog.tsx`):**
  - Protects destructive operations (`Cancel All`, `Clear History`, `Sign Out`) with keyboard Escape handling, explicit confirm/cancel actions, and loading protection.

---

## 4. Honest Telemetry & Browser Preview Behavior
- Zero simulated speeds, zero fake progress bars, and zero hardcoded metrics exist anywhere in the frontend.
- When running outside Tauri (`!isTauriRuntime()`), `tauriBridge.ts` safely falls back to an explicit non-intrusive preview banner and zeroed idle telemetry rather than throwing unhandled exceptions or displaying fabricated numbers.

---

## 5. Browser Visual Verification (Playwright CLI)
- **Round 1 (1440×900):** Verified 6 views across Arabic RTL Dark and English LTR Light with `0` console errors and `0` runtime warnings. Visual critique identified Arabic RTL BiDi reversal on numeric/unit readouts (`B/s 0`, `12 / 0`, `KiB 512`, `V11 Telegram Turbo`, `(12) 6 / 6`).
- **Fix Applied:** Added `dir="ltr"` isolation wrappers on numeric/unit telemetry readouts, chunk-size cards, worker allocation previews, and brand header across `App.tsx`, `DashboardView.tsx`, `SettingsView.tsx`, and `PerformanceMonitorView.tsx`.
- **Round 2 (1440×900):** Re-captured Dashboard, Settings, and Performance Monitor in Arabic RTL Dark and confirmed clean LTR rendering of all numbers, units, ratios, and brand badges with `0` console errors.
